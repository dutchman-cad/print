"""Portable installer checks; synthetic binaries and Mac tools, no network or printers."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import runpy
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


dmg = load("dmg_settings", ROOT / "scripts/dmg-settings.py")
art = load("dmg_art", ROOT / "assets/dmg/make.py")


def contrast(color, other):
    def luminance(hex_color):
        channels = [int(hex_color[i:i + 2], 16) / 255 for i in (1, 3, 5)]
        linear = [c / 12.92 if c <= .04045 else ((c + .055) / 1.055) ** 2.4 for c in channels]
        return sum(c * weight for c, weight in zip(linear, (.2126, .7152, .0722)))
    a, b = sorted((luminance(color), luminance(other)))
    return (b + .05) / (a + .05)


class LayoutTests(unittest.TestCase):
    def test_headless_settings_have_only_the_two_installation_items(self):
        options = {"app": "/synthetic/Dutchman Print.app", "icon": "/synthetic/icon.icns",
                   "background": "/synthetic/background.tiff", "version": "0.1.0-rc.1"}
        settings = runpy.run_path(str(ROOT / "scripts/dmg-settings.py"), {"defines": options})
        self.assertEqual(settings["files"], [options["app"]])
        self.assertEqual(settings["symlinks"], {"Applications": "/Applications"})
        self.assertEqual(settings["icon_locations"], {dmg.APP_NAME: (170, 192), "Applications": (470, 192)})
        self.assertEqual(settings["window_rect"], ((100, 100), (640, 440)))
        self.assertEqual(settings["icon_size"], 112)
        self.assertEqual(settings["text_size"], 13)
        self.assertEqual(settings["scroll_position"], (0, 0))
        self.assertEqual(settings["default_view"], "icon-view")
        self.assertIsNone(settings["arrange_by"])
        self.assertEqual(settings["background"], options["background"])
        self.assertEqual(settings["icon"], options["icon"])
        for x, y in settings["icon_locations"].values():
            self.assertGreater(x - settings["icon_size"] / 2, 0)
            self.assertLess(x + settings["icon_size"] / 2, 640)
            self.assertGreater(y - settings["icon_size"] / 2, 0)
            self.assertLess(y + settings["icon_size"] / 2 + 40, 440)
        for flag in ("show_toolbar", "show_sidebar", "show_status_bar", "show_tab_view",
                     "show_pathbar", "include_list_view_settings"):
            self.assertIs(settings[flag], False, flag)

    def test_release_and_candidate_plists_keep_the_display_version(self):
        for version in ("0.1.0", "0.1.0-rc.1", "12.3.45-rc.23"):
            with self.subTest(version=version):
                text = dmg.bundle_plist(version)
                self.assertTrue(text.startswith(b'<?xml version="1.0"'))
                value = plistlib.loads(text)
                self.assertEqual(value["CFBundleShortVersionString"], version)
                self.assertEqual(value["CFBundleVersion"], version.split("-", 1)[0])
                self.assertEqual(value["CFBundleExecutable"], "DutchmanPrint")
                self.assertEqual(value["CFBundleIdentifier"], "io.github.dutchman-cad.dutchman-print")
                self.assertEqual(value["CFBundleDisplayName"], "Dutchman Print")
                self.assertEqual(value["CFBundleIconFile"], "DutchmanPrint.icns")
                self.assertEqual(value["CFBundlePackageType"], "APPL")
                self.assertEqual(value["LSMinimumSystemVersion"], "11.0")
                self.assertIs(value["LSUIElement"], True)
                self.assertEqual(value["NSHumanReadableCopyright"], "Apache License 2.0")

    def test_versions_refuse_paths_markup_and_malformed_candidates(self):
        for version in ("", "v0.1.0", "../1.2.3", "0.1", "1.2.3-rc.0", "1.2.3-beta.1",
                        "1.2.3\n", "1.2.3-rc.1\n", "1.2.<3", "1.2.3-rc.2x"):
            with self.subTest(version=version), self.assertRaisesRegex(ValueError, "X.Y.Z"):
                dmg.bundle_plist(version)

    def test_label_ground_contrast_for_both_finder_appearances(self):
        black = contrast(art.LABEL_GROUND, "#000000")
        white = contrast(art.LABEL_GROUND, "#FFFFFF")
        self.assertAlmostEqual(black, 5.98, places=2)
        self.assertAlmostEqual(white, 3.51, places=2)
        self.assertGreaterEqual(black, 4.5)
        self.assertGreaterEqual(white, 3.0)
        tree = ET.fromstring((ROOT / "assets/dmg/background.svg").read_text())
        ns = {"svg": "http://www.w3.org/2000/svg"}
        band = tree.find("svg:path[@id='label-ground']", ns)
        self.assertEqual(band.get("fill"), art.LABEL_GROUND)
        for x, _ in dmg.settings({"app": "a", "background": "b", "icon": "i", "version": "0.1.0"})["icon_locations"].values():
            self.assertIn(f"M{x - 64} 250H{x + 64}A14 14 0 0 1 {x + 64} 278H{x - 64}", band.get("d"))

    def test_artwork_is_current_and_uses_paths_instead_of_fonts(self):
        source = (ROOT / "assets/dmg/background.svg").read_text()
        self.assertEqual(source, art.svg())
        tree = ET.fromstring(source)
        self.assertFalse(any(node.tag.rsplit("}", 1)[-1] in ("text", "image", "use") for node in tree.iter()))
        labels = [node.get("aria-label") for node in tree.iter() if node.get("aria-label")]
        self.assertEqual(labels[0], "Drag Dutchman Print to Applications")
        self.assertEqual(" ".join(labels[1:]), "First time: open it, click Done, then System Settings > Privacy & Security > Open Anyway.")

    def test_png_sizes_and_resolution(self):
        for suffix, width, height, density in (("", 640, 440, 2834), ("@2x", 1280, 880, 5669)):
            data = (ROOT / f"assets/dmg/background{suffix}.png").read_bytes()
            self.assertEqual(data[:8], b"\x89PNG\r\n\x1a\n")
            self.assertEqual(struct.unpack(">II", data[16:24]), (width, height))
            pos = 8
            densities = []
            while pos < len(data):
                length = int.from_bytes(data[pos:pos + 4], "big")
                if data[pos + 4:pos + 8] == b"pHYs":
                    densities.append(struct.unpack(">IIB", data[pos + 8:pos + 8 + length]))
                pos += length + 12
            self.assertEqual(len(densities), 1)
            x, y, units = densities[0]
            self.assertLessEqual(abs(x - density), 1)
            self.assertEqual(x, y)
            self.assertEqual(units, 1)

    def test_packaging_dependencies_are_exactly_pinned_with_supplied_hashes(self):
        pins = (ROOT / "scripts/dmg-requirements.txt").read_text().splitlines()
        self.assertEqual([line for line in pins if line and not line.startswith("#")], [
            "dmgbuild==2.0.0 --hash=sha256:3d4f33f3a0def7ae2a43701a40aa6ae341f90445433694abd4bc67aab779d2f8",
            "ds-store==1.3.4 --hash=sha256:6d8ae662921846c96b03c244a92aab19a5b4fb3d9cada118fc83cace9250f049",
            "mac-alias==2.2.4 --hash=sha256:c20f95f75d7f966dd8ea2f84c317d4ff4abee0db9cc8a13b454891c15aa04226",
        ])


class InputTests(unittest.TestCase):
    def setUp(self):
        (ROOT / ".lane").mkdir(exist_ok=True)
        self.folder = tempfile.TemporaryDirectory(prefix="test-macos-dmg-", dir=ROOT / ".lane")
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        for name in ("LICENSE", "NOTICE", "assets/icon/DutchmanPrint.icns", "assets/dmg/background.png",
                     "assets/dmg/background@2x.png", "scripts/dmg-requirements.txt"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"Synthetic {name}\n")
        self.arm, self.intel = self.root / "arm inputs", self.root / "intel inputs"
        for folder in (self.arm, self.intel):
            folder.mkdir()
            for name in ("dutchman-print", "dutchman-print-app", *dmg.NOTICES):
                path = folder / name
                path.write_text(f"Synthetic {name}\n")
                if name.startswith("dutchman-print"):
                    path.chmod(0o755)
        self.out = self.root / "Print 0.1.0.dmg"

    def test_inputs_include_both_binaries_and_both_notice_files(self):
        dmg.check_inputs("0.1.0-rc.1", self.arm, self.intel, self.out, self.root)
        for folder in (self.arm, self.intel):
            for name in ("dutchman-print", "dutchman-print-app", *dmg.NOTICES):
                path = folder / name
                content = path.read_bytes()
                for missing in (True, False):
                    with self.subTest(folder=folder.name, name=name, missing=missing):
                        if missing:
                            path.unlink()
                        else:
                            path.write_bytes(b"")
                        with self.assertRaisesRegex(ValueError, "Missing or empty package input"):
                            dmg.check_inputs("0.1.0", self.arm, self.intel, self.out, self.root)
                        path.write_bytes(content)
                        path.chmod(0o755)

    def test_nonexecutable_input_is_refused(self):
        (self.arm / "dutchman-print-app").chmod(0o644)
        with self.assertRaisesRegex(ValueError, "not executable"):
            dmg.check_inputs("0.1.0", self.arm, self.intel, self.out, self.root)

    def test_identical_notices_are_included_once(self):
        app = self.root / dmg.APP_NAME
        dmg.prepare("0.1.0", self.arm, self.intel, app, self.root)
        resources = app / "Contents/Resources"
        self.assertEqual({p.name for p in resources.iterdir()}, {*dmg.NOTICES, "LICENSE", "NOTICE", "DutchmanPrint.icns"})
        for name in dmg.NOTICES:
            self.assertEqual((resources / name).read_bytes(), (self.arm / name).read_bytes())

    def test_differing_notices_preserve_both_targets_independently(self):
        for name in dmg.NOTICES:
            (self.intel / name).write_text("Synthetic Intel license text\n")
            expected = dmg.notice_inputs(self.arm, self.intel)
            paths = {destination for _, destination in expected}
            self.assertIn(Path(dmg.TARGETS[0]) / name, paths)
            self.assertIn(Path(dmg.TARGETS[1]) / name, paths)
        app = self.root / dmg.APP_NAME
        dmg.prepare("0.1.0-rc.1", self.arm, self.intel, app, self.root)
        for target, folder in zip(dmg.TARGETS, (self.arm, self.intel)):
            for name in dmg.NOTICES:
                self.assertEqual((app / "Contents/Resources" / target / name).read_bytes(), (folder / name).read_bytes())

    def test_missing_notices_never_create_a_partial_bundle(self):
        (self.intel / dmg.NOTICES[1]).unlink()
        app = self.root / dmg.APP_NAME
        with self.assertRaisesRegex(ValueError, "RUST-LIBRARY-NOTICES.html"):
            dmg.prepare("0.1.0", self.arm, self.intel, app, self.root)
        self.assertFalse(app.exists())

    def test_argument_errors_and_missing_notices_are_reported_before_mac_tools(self):
        script = str(ROOT / "scripts/macos-dmg.sh")
        for args in ([], ["0.1.0"], ["1", "2", "3", "4", "5"]):
            result = subprocess.run(["bash", script, *args], capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 2)
            self.assertIn("Usage:", result.stderr)
        result = subprocess.run(["bash", script, "bad-version", str(self.arm), str(self.intel), str(self.out)],
                                capture_output=True, text=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("X.Y.Z", result.stderr)
        for folder in (self.arm, self.intel):
            for name in dmg.NOTICES:
                path = folder / name
                contents = path.read_bytes()
                path.unlink()
                result = subprocess.run(["bash", script, "0.1.0", str(self.arm), str(self.intel), str(self.out)],
                                        capture_output=True, text=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(name, result.stderr)
                self.assertNotIn("requires macOS", result.stderr)
                path.write_bytes(contents)

    def test_invalid_output_paths_and_existing_outputs_are_refused(self):
        for name in ("Print.zip", "Print\n.dmg", "Print\\.dmg"):
            with self.assertRaisesRegex(ValueError, "output filename"):
                dmg.check_inputs("0.1.0", self.arm, self.intel, self.root / name, self.root)
        for suffix in ("", ".sha256"):
            path = self.out.with_name(self.out.name + suffix)
            path.write_text("Do not overwrite\n")
            with self.assertRaisesRegex(ValueError, "already exists"):
                dmg.check_inputs("0.1.0", self.arm, self.intel, self.out, self.root)
            path.unlink()

    def test_checksum_matches_the_archive_format(self):
        self.out.write_bytes(b"Synthetic disk image\n")
        dmg.write_checksum(self.out)
        digest = hashlib.sha256(self.out.read_bytes()).hexdigest()
        self.assertEqual(self.out.with_name(self.out.name + ".sha256").read_text(), f"{digest}  {self.out.name}\n")

    def mounted_fixture(self):
        original = self.root / "staged" / dmg.APP_NAME
        dmg.prepare("0.1.0", self.arm, self.intel, original, self.root)
        for name in ("Contents/MacOS/DutchmanPrint", "Contents/Helpers/dutchman-print"):
            path = original / name
            path.write_text("Synthetic executable\n")
            path.chmod(0o755)
        mount = self.root / "mounted"
        mount.mkdir()
        shutil.copytree(original, mount / dmg.APP_NAME)
        (mount / "Applications").symlink_to("/Applications")
        (mount / ".DS_Store").write_bytes(b"Synthetic view settings\n")
        shutil.copyfile(original / "Contents/Resources/DutchmanPrint.icns", mount / ".VolumeIcon.icns")
        background = self.root / "background.tiff"
        background.write_bytes(b"Synthetic TIFF\n")
        shutil.copyfile(background, mount / ".background.tiff")
        return mount, original, background

    def test_finished_image_requires_all_metadata_and_exact_app_contents(self):
        mount, original, background = self.mounted_fixture()
        dmg.check_mounted(mount, original, background)
        for name in (".DS_Store", ".VolumeIcon.icns", ".background.tiff",
                     f"{dmg.APP_NAME}/Contents/Resources/{dmg.NOTICES[0]}"):
            path = mount / name
            contents = path.read_bytes()
            path.unlink()
            with self.subTest(name=name), self.assertRaises(ValueError):
                dmg.check_mounted(mount, original, background)
            path.write_bytes(contents)
        program = mount / dmg.APP_NAME / "Contents/MacOS/DutchmanPrint"
        program.chmod(0o644)
        with self.assertRaisesRegex(ValueError, "nonexecutable"):
            dmg.check_mounted(mount, original, background)

    def test_finished_image_refuses_an_extra_item_app_or_wrong_link(self):
        mount, original, background = self.mounted_fixture()
        for name in ("Read me.txt", "Other.app", ".Hidden.app"):
            path = mount / name
            path.write_text("Synthetic extra item\n")
            with self.assertRaises(ValueError):
                dmg.check_mounted(mount, original, background)
            path.unlink()
        (mount / "Applications").unlink()
        (mount / "Applications").symlink_to("/Wrong")
        with self.assertRaisesRegex(ValueError, "Applications link"):
            dmg.check_mounted(mount, original, background)

    def test_finished_image_refuses_modified_files_and_artwork(self):
        mount, original, background = self.mounted_fixture()
        for path in (mount / ".VolumeIcon.icns", mount / ".background.tiff",
                     mount / dmg.APP_NAME / "Contents/Resources/LICENSE"):
            data = path.read_bytes()
            path.write_bytes(b"Tampered\n")
            with self.subTest(path=path.name), self.assertRaises(ValueError):
                dmg.check_mounted(mount, original, background)
            path.write_bytes(data)


# These stand-ins exercise the shell's orchestration and failure handling only.
# They neither emulate Apple formats/signatures nor claim to prove a Mac build.
FAKE_TOOLS = r'''
import json
import os
from pathlib import Path
import runpy
import shutil
import sys

tool = Path(sys.argv[0]).name
args = sys.argv[1:]
with open(os.environ["TOOL_LOG"], "a") as log:
    log.write(json.dumps([tool, *args]) + "\n")
fail = os.environ.get("FAIL_STEP", "")
if tool == "python3":
    if args[:2] == ["-m", "venv"]:
        bin_dir = Path(args[2]) / "bin"
        bin_dir.mkdir(parents=True)
        for name in ("python3", "dmgbuild"):
            (bin_dir / name).symlink_to(Path(__file__).resolve())
    elif "pip" in args:
        required = ("--require-hashes", "--only-binary", ":all:", "--no-cache-dir", "-r")
        assert all(arg in args for arg in required), args
        if fail == "pip":
            sys.exit(1)
    else:
        os.execv(sys.executable, [sys.executable, *args])
elif tool == "uname":
    print("Darwin")
elif tool == "lipo":
    if "-create" in args:
        shutil.copyfile(args[1], args[args.index("-output") + 1])
    else:
        assert "-verify_arch" in args and "arm64" in args and "x86_64" in args
        if fail == "architecture":
            sys.exit(1)
elif tool == "codesign":
    if "--deep" in args:
        sys.exit(1)
    if fail == "mounted-signature" and "--verify" in args and "/mounted/" in args[-1]:
        sys.exit(1)
elif tool in ("sips", "tiffutil"):
    Path(args[args.index("--out" if tool == "sips" else "-out") + 1]).write_bytes(b"Synthetic TIFF\n")
elif tool == "dmgbuild":
    defines = dict(args[i + 1].split("=", 1) for i, arg in enumerate(args) if arg == "-D")
    settings = runpy.run_path(args[args.index("-s") + 1], {"defines": defines})
    assert args[-2] == "Dutchman Print " + defines["version"]
    image = Path(os.environ["DMG_TEST_ROOT"]) / "image-source"
    image.mkdir()
    shutil.copytree(defines["app"], image / "Dutchman Print.app")
    (image / "Applications").symlink_to(settings["symlinks"]["Applications"])
    (image / ".DS_Store").write_bytes(b"Synthetic view settings\n")
    shutil.copyfile(defines["icon"], image / ".VolumeIcon.icns")
    if fail != "background":
        shutil.copyfile(defines["background"], image / ".background.tiff")
    Path(args[-1]).write_bytes(b"Synthetic DMG\n")
elif tool == "hdiutil":
    if args[0] == "verify" and fail == "image-verify":
        sys.exit(1)
    if args[0] == "attach":
        assert "-readonly" in args
        source = Path(os.environ["DMG_TEST_ROOT"]) / "image-source"
        shutil.copytree(source, args[args.index("-mountpoint") + 1], dirs_exist_ok=True, symlinks=True)
'''


class ShellPipelineTests(unittest.TestCase):
    setUp = InputTests.setUp

    def run_packager(self, fail=""):
        for name in ("macos-dmg.sh", "dmg-settings.py", "dmg-requirements.txt"):
            shutil.copyfile(ROOT / "scripts" / name, self.root / "scripts" / name)
        tools = self.root / "tools"
        tools.mkdir()
        driver = tools / "driver.py"
        driver.write_text(f"#!{sys.executable}\n" + FAKE_TOOLS)
        driver.chmod(0o755)
        for name in ("python3", "uname", "lipo", "codesign", "plutil", "hdiutil", "sips", "tiffutil"):
            (tools / name).symlink_to(driver)
        for folder in (self.arm, self.intel):
            for name in ("dutchman-print", "dutchman-print-app"):
                (folder / name).write_text(f'#!{sys.executable}\nimport os\n'
                                          f'print("{name} " + os.environ.get("STANDIN_VERSION", "0.1.0-rc.1"))\n')
        env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"],
                   TOOL_LOG=str(self.root / "commands.jsonl"), DMG_TEST_ROOT=str(self.root),
                   FAIL_STEP=fail, PYTHONDONTWRITEBYTECODE="1", TMPDIR=str(ROOT / ".lane"))
        if fail == "version":
            env["STANDIN_VERSION"] = "0.0.0"
        result = subprocess.run(["bash", str(self.root / "scripts/macos-dmg.sh"), "0.1.0-rc.1",
                                 str(self.arm), str(self.intel), str(self.out)],
                                env=env, capture_output=True, text=True, timeout=15)
        calls = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
        return result, calls

    def test_universal_signing_versions_headless_layout_and_final_verification(self):
        result, calls = self.run_packager()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        signatures = [call for call in calls if call[0] == "codesign"]
        self.assertEqual(signatures[0][1:-1], ["--force", "--sign", "-", "--timestamp=none"])
        self.assertTrue(signatures[0][-1].endswith("/Contents/Helpers/dutchman-print"))
        self.assertTrue(signatures[1][-1].endswith("/Dutchman Print.app"))
        self.assertEqual(len(signatures), 6)
        self.assertTrue(all("--strict" in call for call in signatures[2:]))
        self.assertTrue(all("--deep" not in call for call in signatures))
        architectures = [call for call in calls if call[0] == "lipo" and "-verify_arch" in call]
        self.assertEqual(len(architectures), 2)
        self.assertTrue(all(call[2:] == ["-verify_arch", "arm64", "x86_64"] for call in architectures))
        image_commands = [call for call in calls if call[0] == "hdiutil"]
        self.assertEqual([call[1] for call in image_commands], ["verify", "attach", "detach"])
        self.assertIn("-readonly", image_commands[1])
        checksum = self.out.with_name(self.out.name + ".sha256")
        self.assertEqual(checksum.read_text(), f"{hashlib.sha256(self.out.read_bytes()).hexdigest()}  {self.out.name}\n")

    def test_missing_architecture_fails_before_signing(self):
        result, calls = self.run_packager("architecture")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(call[0] in ("codesign", "dmgbuild") for call in calls))

    def test_version_mismatch_fails_before_creating_an_image(self):
        result, calls = self.run_packager("version")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not report version", result.stderr)
        self.assertFalse(any(call[0] == "dmgbuild" for call in calls))

    def test_missing_background_fails_detaches_and_never_writes_a_checksum(self):
        result, calls = self.run_packager("background")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("background artwork", result.stderr)
        self.assertTrue(any(call[:2] == ["hdiutil", "detach"] for call in calls))
        self.assertFalse(self.out.with_name(self.out.name + ".sha256").exists())

    def test_failed_dependency_install_has_no_plain_image_fallback(self):
        result, calls = self.run_packager("pip")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(call[0] in ("dmgbuild", "hdiutil") for call in calls))
        self.assertFalse(self.out.exists())

    def test_bad_image_is_rejected_before_mounting(self):
        result, calls = self.run_packager("image-verify")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(call[:2] == ["hdiutil", "attach"] for call in calls))
        self.assertFalse(self.out.with_name(self.out.name + ".sha256").exists())

    def test_bad_mounted_signature_is_rejected_and_detached(self):
        result, calls = self.run_packager("mounted-signature")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(any(call[:2] == ["hdiutil", "detach"] for call in calls))
        self.assertFalse(self.out.with_name(self.out.name + ".sha256").exists())


if __name__ == "__main__":
    unittest.main()
