"""Synthetic Windows packaging checks, runnable on Linux without network or Inno Setup."""

import hashlib
import importlib.util
import io
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("windows_installer", ROOT / "scripts/windows-installer.py")
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)


class WindowsInstallerTests(unittest.TestCase):
    def setUp(self):
        lane = ROOT / ".lane"
        lane.mkdir(exist_ok=True)
        self.folder = tempfile.TemporaryDirectory(dir=lane)
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        self.binaries = self.root / "binaries with spaces"
        self.binaries.mkdir()
        for name in installer.PAYLOAD:
            (self.binaries / name).write_bytes(b"Synthetic input.\n")
        for name in ("LICENSE", "NOTICE", "assets/icon/DutchmanPrint.ico",
                     "packaging/windows/dutchman-print.iss", "packaging/windows/README.txt"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"Synthetic input.\n")
        for kind in ("wizard", "small"):
            for scale in installer.ART_SCALES:
                (self.root / f"packaging/windows/{kind}-{scale}.bmp").write_bytes(b"Synthetic BMP")

    def test_release_and_candidate_numeric_versions(self):
        self.assertEqual(installer.version_info("0.1.0"), "0.1.0.65535")
        self.assertEqual(installer.version_info("0.1.0-rc.1"), "0.1.0.1")
        self.assertEqual(installer.version_info("1.2.3-rc.12"), "1.2.3.12")
        for version in ("0.1.0", "0.1.0-rc.1", "65535.65535.65535-rc.65534"):
            self.assertRegex(installer.version_info(version), r"^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$")

    def test_bad_or_unrepresentable_versions_are_refused(self):
        for version in ("v0.1.0", "0.1", "0.1.0\n", "../oops", "0.1.0-beta.1",
                        "0.1.0-rc.0", "0.1.0-rc.01", "01.1.0", "0.1.0-rc.65535",
                        "65536.1.0", "9" * 5000 + ".1.0", "0.1.0+metadata"):
            with self.subTest(version=version[:80]), self.assertRaises(ValueError):
                installer.version_info(version)

    def test_missing_and_empty_inputs_are_refused(self):
        installer.inputs(self.root, self.binaries)
        paths = [self.binaries / name for name in installer.PAYLOAD]
        paths += [self.root / name for name in ("LICENSE", "NOTICE", "assets/icon/DutchmanPrint.ico",
                  "packaging/windows/README.txt", "packaging/windows/dutchman-print.iss")]
        paths += list((self.root / "packaging/windows").glob("*.bmp"))
        for path in paths:
            data = path.read_bytes()
            path.unlink()
            with self.subTest(path=path.name), self.assertRaisesRegex(ValueError, "Missing or empty"):
                installer.inputs(self.root, self.binaries)
            path.write_bytes(b"")
            with self.subTest(path=path.name), self.assertRaisesRegex(ValueError, "Missing or empty"):
                installer.inputs(self.root, self.binaries)
            path.write_bytes(data)

    def test_both_programs_must_have_a_static_c_runtime(self):
        for name in installer.PAYLOAD[:2]:
            with self.subTest(name=name):
                path = self.binaries / name
                path.write_bytes(b"MZ\0VCRUNTIME140.dll\0")
                with self.assertRaisesRegex(ValueError, "Visual C"):
                    installer.inputs(self.root, self.binaries)
                path.write_bytes(b"Synthetic input")

    def test_checksum_refusal_prevents_execution(self):
        work = self.root / ".lane/windows-installer"
        work.mkdir(parents=True)
        (work / f"innosetup-{installer.INNO_VERSION}-x64.exe").write_bytes(b"Tampered compiler")
        with patch.object(installer.sys, "platform", "win32"), \
                patch.object(installer.subprocess, "run") as run, \
                patch.object(installer.urllib.request, "urlopen") as request:
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                installer.package("0.1.0", self.binaries, self.root)
            run.assert_not_called()
            request.assert_not_called()

    def test_download_is_pinned_and_cached_bytes_are_rechecked(self):
        self.assertEqual(installer.INNO_URL, "https://github.com/jrsoftware/issrc/releases/download/"
                         "is-7_1_1/innosetup-7.1.1-x64.exe")
        self.assertEqual(installer.INNO_SHA256,
                         "8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0")
        target = self.root / "inno.exe"
        with patch.object(installer.urllib.request, "urlopen", return_value=io.BytesIO(b"incorrect")):
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                installer.download(target)
        with patch.object(installer.urllib.request, "urlopen") as request:
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                installer.download(target)
            request.assert_not_called()

    def test_successful_compile_and_checksum_match_release_format(self):
        for version in ("0.1.0", "0.1.0-rc.1"):
            with self.subTest(version=version):
                calls = []

                def run(arguments, **kwargs):
                    calls.append(arguments)
                    self.assertTrue(kwargs["check"])
                    self.assertEqual(kwargs["timeout"], 300)
                    self.assertEqual(kwargs["env"]["TEMP"], str(self.root / ".lane/windows-installer/tmp"))
                    self.assertEqual(kwargs["env"]["TMP"], kwargs["env"]["TEMP"])
                    if len(calls) == 1:
                        compiler = self.root / f".lane/windows-installer/inno-{installer.INNO_VERSION}/ISCC.exe"
                        compiler.parent.mkdir(parents=True, exist_ok=True)
                        compiler.write_bytes(b"Synthetic compiler")
                    else:
                        artifact = self.root / f"dist/dutchman-print-{version}-{installer.TARGET}-setup.exe"
                        artifact.write_bytes(b"Synthetic installer")

                with patch.object(installer.sys, "platform", "win32"), \
                        patch.object(installer.urllib.request, "urlopen", return_value=io.BytesIO(b"compiler")), \
                        patch.object(installer, "INNO_SHA256", hashlib.sha256(b"compiler").hexdigest()), \
                        patch.object(installer.subprocess, "run", side_effect=run):
                    archive = installer.package(version, self.binaries, self.root)
                self.assertIn("/CURRENTUSER", calls[0])
                self.assertIn("/VERYSILENT", calls[0])
                self.assertIn(f"/DAppVersion={version}", calls[1])
                self.assertIn(f"/DNumericVersion={installer.version_info(version)}", calls[1])
                self.assertIn(f"/DBinariesDir={self.binaries}", calls[1])
                self.assertEqual(archive.with_suffix(".exe.sha256").read_bytes(),
                                 f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n".encode())

    def test_success_requires_compiler_and_output(self):
        with patch.object(installer.sys, "platform", "win32"), \
                patch.object(installer, "download"), patch.object(installer.subprocess, "run"):
            with self.assertRaisesRegex(ValueError, "ISCC.exe"):
                installer.package("0.1.0", self.binaries, self.root)
            compiler = self.root / f".lane/windows-installer/inno-{installer.INNO_VERSION}/ISCC.exe"
            compiler.parent.mkdir(parents=True)
            compiler.write_bytes(b"Synthetic compiler")
            dist = self.root / "dist"
            dist.mkdir()
            old = dist / f"dutchman-print-0.1.0-{installer.TARGET}-setup.exe"
            old.write_bytes(b"Stale build")
            old.with_suffix(".exe.sha256").write_bytes(b"Stale checksum")
            with self.assertRaisesRegex(ValueError, "setup.exe"):
                installer.package("0.1.0", self.binaries, self.root)
            self.assertFalse(old.exists())
            self.assertFalse(old.with_suffix(".exe.sha256").exists())

    def test_invalid_input_is_checked_before_download(self):
        with patch.object(installer.urllib.request, "urlopen") as request:
            with self.assertRaises(ValueError):
                installer.package("../bad", self.binaries, self.root)
            (self.binaries / "dutchman-print-app.exe").unlink()
            with self.assertRaisesRegex(ValueError, "dutchman-print-app.exe"):
                installer.package("0.1.0", self.binaries, self.root)
            request.assert_not_called()

    def test_installer_has_required_windows_settings(self):
        script = (ROOT / "packaging/windows/dutchman-print.iss").read_text()
        settings = dict(line.split("=", 1) for line in script.splitlines()
                        if "=" in line and not line.startswith((" ", ";", "#")))
        for key, value in {"PrivilegesRequired": "lowest", "ArchitecturesAllowed": "x64compatible",
                           "ArchitecturesInstallIn64BitMode": "x64compatible", "MinVersion": "10.0.17763",
                           "DefaultDirName": r"{localappdata}\Programs\Dutchman Print",
                           "AppPublisher": "Dutchman CAD", "ChangesEnvironment": "yes",
                           "WizardStyle": "modern dynamic", "CloseApplications": "no",
                           "RestartApplications": "no", "DisableWelcomePage": "no"}.items():
            self.assertEqual(settings[key], value)
        self.assertNotIn("PrivilegesRequiredOverridesAllowed", script)
        self.assertNotIn("[UninstallDelete]", script)
        self.assertNotIn("[InstallDelete]", script)
        self.assertIn('#define PrintId "{1D680DAF-839B-4942-A8AC-7A7A13FEA594}"', script)
        self.assertIn('Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked', script)
        self.assertIn('Name: "userpath"; Description: "Add the dutchman-print command to &PATH"', script)
        self.assertIn('Flags: nowait postinstall skipifsilent', script)
        for name in (*installer.PAYLOAD, "LICENSE", "NOTICE", "README.txt", "DutchmanPrint.ico"):
            self.assertIn(name, script)

    def test_process_guards_and_path_ownership_are_present(self):
        script = (ROOT / "packaging/windows/dutchman-print.iss").read_text()
        self.assertIn('QueryFullProcessImageName(Handle, 0, Image, Size)', script)
        self.assertIn('if IsPrintPath(Image)', script)
        self.assertIn('TerminateProcess(Handle, 0)', script)
        self.assertIn('function PrepareToInstall', script)
        self.assertIn('function InitializeUninstall', script)
        self.assertIn("CompareText(ParamStr(I), '/CLOSEPRINT') = 0", script)
        self.assertIn('ComparePackedVersion(OldVersion, NewVersion) <= 0', script)
        self.assertIn("'PathEntry'", script)
        self.assertIn('CompareText(Part, Entry)', script)
        self.assertIn('if ContainsPath(Paths, Entry) then exit', script)
        self.assertNotIn('taskkill', script.lower())

    def test_dark_mode_shows_the_same_artwork(self):
        script = (ROOT / "packaging/windows/dutchman-print.iss").read_text()
        lines = dict(line.split("=", 1) for line in script.splitlines() if line.startswith("Wizard"))
        for name in ("WizardImageFile", "WizardSmallImageFile"):
            self.assertEqual(lines[f"{name}DynamicDark"], lines[name])

    def test_all_artwork_sizes_are_valid_24_bit_bitmaps(self):
        for kind in ("wizard", "small"):
            for scale in installer.ART_SCALES:
                with self.subTest(kind=kind, scale=scale):
                    image = (ROOT / f"packaging/windows/{kind}-{scale}.bmp").read_bytes()
                    self.assertEqual(image[:2], b"BM")
                    self.assertEqual(struct.unpack_from("<I", image, 2)[0], len(image))
                    width, height = struct.unpack_from("<ii", image, 18)
                    expected = (164, 314) if kind == "wizard" else (55, 55)
                    self.assertEqual((width, height), tuple(round(n * scale / 100) for n in expected))
                    self.assertEqual(struct.unpack_from("<H", image, 28)[0], 24)

    def test_only_known_preprocessor_lines_start_with_a_hash(self):
        # Inno Setup reads every such line as a directive, even inside a Pascal expression.
        script = (ROOT / "packaging/windows/dutchman-print.iss").read_text()
        for line in script.splitlines():
            if line.lstrip().startswith("#"):
                self.assertRegex(line, r"^ *#(ifndef|error|endif|define)\b")


if __name__ == "__main__":
    unittest.main()
