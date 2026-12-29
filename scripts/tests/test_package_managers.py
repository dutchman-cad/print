"""Package manager files from an invented release; no builds, installs, or network access."""

import hashlib
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

import yaml

from release_files import add_installers

SCRIPTS = Path(__file__).resolve().parents[1]
SCRIPT = SCRIPTS / "package-managers.py"
spec = importlib.util.spec_from_file_location("package_managers", SCRIPT)
managers = importlib.util.module_from_spec(spec)
spec.loader.exec_module(managers)
packaging = managers.packaging

VERSION = "7.8.9"
WINDOWS = "x86_64-pc-windows-msvc"
WINGET = "winget/manifests/d/DutchmanCAD/DutchmanPrint/7.8.9/DutchmanCAD.DutchmanPrint"
# Anything that starts, enables, or registers a service during installation.
STARTS = re.compile(r"systemctl|launchctl|schtasks|Start-Process|enable --now|brew services start", re.I)


def make_release(root: Path, version: str) -> Path:
    """Pack invented programs with the release workflow's own script; returns its dist folder."""
    for name in ("README.md", "LICENSE", "NOTICE", "release-notes.md"):
        (root / name).write_text(f"Invented {name}\n")
    for target in packaging.TARGETS:
        built = root / "target" / target / "release"
        built.mkdir(parents=True, exist_ok=True)
        binary = built / packaging.names(target, version)[1]
        binary.write_text(f"#!/bin/sh\n# {target}\necho dutchman-print {version}\n")
        (built / packaging.programs(target)[1]).write_text("Invented app\n")
        (built / packaging.NOTICES).write_text("Invented notices\n")
        (built / packaging.RUST_NOTICES).write_text("Invented notices\n")
        packaging.package(target, version, root)
    add_installers(packaging, root, version)
    packaging.verify(version, root)
    return root / "dist"


class PackageManagerTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir=SCRIPTS.parent)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.dist = make_release(self.root, VERSION)
        self.output = self.root / "packages"

    def generate(self) -> Path:
        managers.write(VERSION, self.dist, self.output)
        return self.output

    def archive(self, url: str) -> Path:
        """The packed archive a package downloads, which must exist under exactly that name."""
        base = f"https://github.com/dutchman-cad/print/releases/download/v{VERSION}/"
        self.assertTrue(url.startswith(base), url)
        path = self.dist / url.removeprefix(base)
        self.assertTrue(path.is_file(), url)
        return path

    def assert_download(self, url: str, checksum: str) -> Path:
        path = self.archive(url)
        self.assertEqual(checksum.lower(), hashlib.sha256(path.read_bytes()).hexdigest())
        return path

    def bash(self, script: str, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run(["bash", "-euc", script, "bash", *args], capture_output=True, text=True)

    def test_homebrew_formula(self):
        text = (self.generate() / "homebrew/Formula/dutchman-print.rb").read_text()
        found = re.findall(r'on_(macos|linux|arm|intel) do(?:\s+url "([^"]+)"\s+sha256 "([^"]+)")?', text)
        system, archives = None, {}
        for block, url, checksum in found:
            if url:
                archives[system, block] = self.assert_download(url, checksum).name
            else:
                system = block
        self.assertEqual(archives, {
            (system, chip): packaging.names(target, VERSION)[2] for system, chip, target in (
                ("macos", "arm", "aarch64-apple-darwin"), ("macos", "intel", "x86_64-apple-darwin"),
                ("linux", "arm", "aarch64-unknown-linux-gnu"), ("linux", "intel", "x86_64-unknown-linux-gnu"))})
        self.assertIn(f'  version "{VERSION}"\n  license "Apache-2.0"\n', text)
        self.assertIn('bin.install "dutchman-print"\n', text)
        self.assertIn('assert_equal "dutchman-print #{version}", '
                      'shell_output("#{bin}/dutchman-print --version").strip', text)
        self.assertIn('run [opt_bin/"dutchman-print", "--data-dir", var/"dutchman-print", "serve"]', text)
        # The service block only describes the service; the one command that starts it is a comment.
        code = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))
        self.assertNotRegex(code, STARTS)
        self.assertNotIn("post_install", code)
        if shutil.which("ruby"):
            checked = subprocess.run(["ruby", "-c"], input=text, capture_output=True, text=True)
            self.assertEqual(checked.returncode, 0, checked.stderr)

    def test_homebrew_cask(self):
        text = (self.generate() / "homebrew/Casks/dutchman-print-app.rb").read_text()
        [(checksum, url)] = re.findall(r'sha256 "([^"]+)"\s+url "([^"]+)"', text)
        self.assertEqual(self.assert_download(url, checksum).name, f"dutchman-print-{VERSION}-macos-universal.dmg")
        self.assertIn('  app "Dutchman Print.app"\n', text)
        self.assertIn('args: ["--quit"], must_succeed: false', text)
        self.assertNotRegex(text, STARTS)
        if shutil.which("ruby"):
            checked = subprocess.run(["ruby", "-c"], input=text, capture_output=True, text=True)
            self.assertEqual(checked.returncode, 0, checked.stderr)

    def test_winget_manifests(self):
        base = self.generate() / WINGET
        parts = {kind: yaml.safe_load(base.with_name(base.name + suffix).read_text()) for kind, suffix in (
            ("version", ".yaml"), ("installer", ".installer.yaml"), ("defaultLocale", ".locale.en-US.yaml"))}
        self.assertEqual(len(list(base.parent.iterdir())), 3)
        for kind, part in parts.items():
            self.assertEqual((part["PackageIdentifier"], part["PackageVersion"], part["ManifestType"]),
                             ("DutchmanCAD.DutchmanPrint", VERSION, kind))
        self.assertEqual(parts["version"]["DefaultLocale"], parts["defaultLocale"]["PackageLocale"])
        installer = parts["installer"]
        self.assertEqual((installer["InstallerType"], installer["Scope"]), ("inno", "user"))
        setup = (SCRIPTS.parent / "packaging/windows/dutchman-print.iss").read_text()
        product = re.search(r'#define PrintId "([^"]+)"', setup)[1]
        self.assertEqual(installer["ProductCode"], f"{{{product.strip('{}')}}}_is1")
        self.assertEqual(installer["ExpectedReturnCodes"],
                         [{"InstallerReturnCode": 7, "ReturnResponse": "packageInUse"}])
        [item] = installer["Installers"]
        archive = self.assert_download(item["InstallerUrl"], item["InstallerSha256"])
        self.assertEqual((archive.name, item["Architecture"]), (f"dutchman-print-{VERSION}-{WINDOWS}-setup.exe", "x64"))
        self.assertEqual(parts["defaultLocale"]["License"], "Apache-2.0")
        self.assertNotRegex(parts["defaultLocale"]["InstallationNotes"], STARTS)

    def test_winget_checksum_of_digits_stays_text(self):
        sums = dict.fromkeys(packaging.installers(VERSION), "1" * 64)
        text = managers.winget(VERSION, sums)[WINGET + ".installer.yaml"]
        self.assertEqual(yaml.safe_load(text)["Installers"][0]["InstallerSha256"], "1" * 64)

    def test_scoop_manifest(self):
        manifest = json.loads((self.generate() / "scoop/bucket/dutchman-print.json").read_text())
        self.assertEqual((manifest["version"], manifest["license"]), (VERSION, "Apache-2.0"))
        self.assertEqual(list(manifest["architecture"]), ["64bit"])
        item = manifest["architecture"]["64bit"]
        archive = self.assert_download(item["url"], item["hash"])
        self.assertIn(f"{item['extract_dir']}/{manifest['bin']}", packaging.contents(archive))
        self.assertEqual(manifest["bin"], "dutchman-print.exe")
        [(app, title)] = manifest["shortcuts"]
        self.assertIn(f"{item['extract_dir']}/{app}", packaging.contents(archive))
        self.assertEqual(title, "Dutchman Print")
        self.assert_notes("\n".join(manifest["notes"]))
        self.assertFalse({"installer", "pre_install", "post_install"} & set(manifest))

    def assert_notes(self, notes: str):
        self.assertIn("does not run in the background unless", notes)
        self.assertRegex(notes, r"dutchman-print --data-dir \S+ service-file --output")
        self.assertNotRegex(notes, STARTS)

    def test_arch_package(self):
        folder = self.generate() / "arch"
        for machine in ("x86_64", "aarch64"):
            work = self.root / machine
            found = self.bash('source "$1"; declare -n s="source_$2" h="sha256sums_$2"; '
                              'echo "${#s[@]} ${#h[@]} ${s[0]} ${h[0]}"', str(folder / "PKGBUILD"), machine)
            sources, sums, url, checksum = found.stdout.split()
            self.assertEqual((sources, sums), ("1", "1"))
            archive = self.assert_download(url, checksum)
            self.assertEqual(archive.name, packaging.names(f"{machine}-unknown-linux-gnu", VERSION)[2])
            # As makepkg does: unpack into srcdir, then check() and package().
            built = self.bash('mkdir -p "$3/src" "$3/pkg"; tar -xzf "$4" -C "$3/src"; source "$1"; '
                              'CARCH=$2 srcdir=$3/src pkgdir=$3/pkg; check; package',
                              str(folder / "PKGBUILD"), machine, str(work), str(archive))
            self.assertEqual((built.returncode, built.stderr), (0, ""))
            installed = {str(path.relative_to(work / "pkg")): path for path in (work / "pkg").rglob("*")
                         if path.is_file()}
            licenses = "usr/share/licenses/dutchman-print-bin/"
            self.assertEqual(set(installed), {
                "usr/bin/dutchman-print", "usr/share/doc/dutchman-print-bin/README.md",
                *(licenses + name for name in ("LICENSE", "NOTICE", packaging.NOTICES, packaging.RUST_NOTICES))})
            self.assertEqual(installed["usr/bin/dutchman-print"].stat().st_mode & 0o777, 0o755)

    def test_arch_check_refuses_another_version(self):
        folder = self.generate() / "arch"
        program = self.root / f"src/dutchman-print-{VERSION}-x86_64-unknown-linux-gnu/dutchman-print"
        program.parent.mkdir(parents=True)
        program.write_text(f"#!/bin/sh\necho dutchman-print {VERSION}-rc.1\n")
        program.chmod(0o755)
        checked = self.bash('source "$1"; CARCH=x86_64 srcdir=$2; check',
                            str(folder / "PKGBUILD"), str(self.root / "src"))
        self.assertEqual(checked.returncode, 1)
        self.assertIn("7.8.9-rc.1", checked.stderr)

    def test_arch_srcinfo_states_what_the_pkgbuild_does(self):
        folder = self.generate() / "arch"
        keys = ("pkgdesc pkgver pkgrel url install arch license depends provides conflicts options "
                "source_x86_64 sha256sums_x86_64 source_aarch64 sha256sums_aarch64")
        printed = self.bash('source "$1"; echo "pkgbase = $pkgname"; for key in $2; do declare -n v="$key"; '
                            'for item in "${v[@]}"; do printf "\\t%s = %s\\n" "$key" "$item"; done; done; '
                            'printf "\\npkgname = %s\\n" "$pkgname"', str(folder / "PKGBUILD"), keys)
        self.assertEqual((folder / ".SRCINFO").read_text(), printed.stdout)

    def test_arch_install_only_shows_notes(self):
        file = self.generate() / "arch/dutchman-print-bin.install"
        self.assertIn(f"install={file.name}\n", (file.parent / "PKGBUILD").read_text())
        self.assertNotRegex(file.read_text(), STARTS)
        shown = self.bash('source "$1"; post_install', str(file))
        self.assertEqual((shown.returncode, shown.stderr), (0, ""))
        self.assert_notes(shown.stdout)

    def test_one_file_with_all_checksums_gives_the_same_packages(self):
        self.generate()
        combined = self.root / "SHA256SUMS"
        combined.write_bytes(b"".join(path.read_bytes() for path in self.dist.glob("*.sha256")))
        other = self.root / "other"
        for path in managers.write(VERSION, combined, other):
            self.assertEqual(path.read_bytes(), (self.output / path.relative_to(other)).read_bytes())

    def test_each_missing_checksum_fails_and_writes_nothing(self):
        for target, name in managers.stable_archives(VERSION).items():
            file = self.dist / (name + ".sha256")
            line = file.read_bytes()
            file.unlink()
            with self.subTest(target), self.assertRaisesRegex(ValueError, "missing checksums.*" + re.escape(name)):
                self.generate()
            self.assertFalse(self.output.exists())
            file.write_bytes(line)

    def test_damaged_repeated_and_unknown_checksums_fail(self):
        file = self.dist / (packaging.names(WINDOWS, VERSION)[2] + ".sha256")
        good = file.read_text()
        for bad, message in ((good[1:], "expected lines"), (good.replace("  ", " "), "expected lines"),
                             ("\n", "expected lines"), (good * 2, "more than one checksum"),
                             ("", "missing checksums"), (good + "0" * 64 + "  other.zip\n", "unexpected.*other.zip")):
            file.write_text(bad)
            with self.subTest(bad), self.assertRaisesRegex(ValueError, message):
                self.generate()
        self.assertFalse(self.output.exists())

    def test_a_candidate_never_becomes_a_package(self):
        candidate = VERSION + "-rc.1"
        shutil.rmtree(self.dist)
        dist = make_release(self.root, candidate)
        with self.assertRaisesRegex(ValueError, "release candidate"):
            managers.write(candidate, dist, self.output)
        # Its checksums cannot stand in for the final version's either.
        with self.assertRaisesRegex(ValueError, "missing checksums"):
            managers.write(VERSION, dist, self.output)
        self.assertFalse(self.output.exists())

    def test_command_line(self):
        def run(*args) -> subprocess.CompletedProcess:
            return subprocess.run([sys.executable, str(SCRIPT), *map(str, args)], capture_output=True, text=True)

        done = run(VERSION, self.dist, self.output)
        self.assertEqual((done.returncode, len(done.stdout.splitlines())), (0, 9), done.stderr)
        self.assertTrue(all(Path(line).is_file() for line in done.stdout.splitlines()))
        again = run(VERSION, self.dist, self.output)
        self.assertEqual(again.returncode, 1)
        self.assertIn("Choose a new one", again.stderr)
        for version in (VERSION + "-rc.1", "v" + VERSION, "7.8", "../7.8.9"):
            refused = run(version, self.dist, self.root / "refused")
            self.assertEqual((refused.returncode, refused.stdout), (1, ""), version)
            self.assertTrue(refused.stderr.startswith("Package managers: "))
        self.assertFalse((self.root / "refused").exists())


if __name__ == "__main__":
    unittest.main()
