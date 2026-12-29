"""Synthetic changelog and archive checks; no builds or network access."""

import hashlib
import importlib.util
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
import changelog

spec = importlib.util.spec_from_file_location("package_release", SCRIPTS / "package-release.py")
packaging = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packaging)


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        # Keep synthetic files in the checkout, including on shared machines.
        self.folder = tempfile.TemporaryDirectory(dir=SCRIPTS.parent)
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        (self.root / "CHANGELOG.md").write_text("# Changelog\n\n## Unreleased\n")
        (self.root / "changelog.d").mkdir()
        (self.root / "changelog.d/a.md").write_text("### Docs\n\n- First.\n  Continued.\n")
        (self.root / "changelog.d/b.md").write_text("### Docs\n\n- Second.\n")
        (self.root / "changelog.d/README.md").write_text("Keep me.\n")

    def test_release_is_read_only_and_ordered(self):
        before = {p: p.read_bytes() for p in self.root.rglob("*.md")}
        section = changelog.release("0.1.0", "2026-10-28", self.root)
        self.assertEqual(section, "## 0.1.0 (2026-10-28)\n\n### Docs\n\n- First.\n  Continued.\n- Second.\n")
        self.assertEqual(before, {p: p.read_bytes() for p in self.root.rglob("*.md")})

    def test_explicit_write_and_existing_section(self):
        section = changelog.release("0.1.0", "2026-10-28", self.root, write=True)
        self.assertEqual(changelog.release("0.1.0", root=self.root), section)
        self.assertEqual(list((self.root / "changelog.d").iterdir()),
                         [self.root / "changelog.d/README.md"])
        with self.assertRaises(ValueError):
            changelog.release("0.1.0", root=self.root, write=True)

    def test_opening_comes_first_and_is_used_once(self):
        opening = self.root / "changelog.d/opening.md"
        opening.write_text("Hello.\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n")
        section = changelog.release("0.1.0", "2026-10-28", self.root, write=True)
        self.assertTrue(section.startswith(
            "## 0.1.0 (2026-10-28)\n\nHello.\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n### Docs\n\n"))
        self.assertFalse(opening.exists())
        self.assertEqual(changelog.release("0.1.0", root=self.root), section)

    def test_opening_cannot_be_empty_or_hold_headings(self):
        for text in ("", "Hello.\n\n### Docs\n"):
            (self.root / "changelog.d/opening.md").write_text(text)
            with self.assertRaises(ValueError):
                changelog.check(self.root)

    def test_existing_section_excludes_other_versions_and_new_fragments(self):
        (self.root / "CHANGELOG.md").write_text(
            "# Changelog\n\n## Unreleased\n\n## 0.1.0 (2026-10-28)\n\n### Docs\n\n- Shipped.\n\n## 0.0.9\n\n- Older.\n")
        self.assertEqual(changelog.release("0.1.0", root=self.root),
                         "## 0.1.0 (2026-10-28)\n\n### Docs\n\n- Shipped.\n")

    def test_adjacent_version_headings(self):
        (self.root / "CHANGELOG.md").write_text("# Changelog\n\n## 0.1.0\n## 0.0.9\n")
        self.assertEqual(changelog.release("0.1.0", root=self.root), "## 0.1.0\n")

    def test_a_candidate_reads_fragments_and_never_records_them(self):
        before = {p: p.read_bytes() for p in self.root.rglob("*.md")}
        section = changelog.release("0.1.0-rc.12", "2026-10-28", self.root)
        self.assertTrue(section.startswith("## 0.1.0-rc.12 (2026-10-28)\n\n### Docs\n\n- First.\n"))
        with self.assertRaisesRegex(ValueError, "without --write"):
            changelog.release("0.1.0-rc.12", "2026-10-28", self.root, write=True)
        self.assertEqual(before, {p: p.read_bytes() for p in self.root.rglob("*.md")})

    def test_bad_version_date_fragment_and_empty_input(self):
        for version in ("v0.1.0", "../0.1.0", "0.1", "0.1.0\n", "0.1.0-rc.1\n", "0.1.0-rc.0x"):
            with self.assertRaises(ValueError):
                changelog.release(version, root=self.root)
        with self.assertRaises(ValueError):
            changelog.release("0.1.0", "2026-02-30", self.root)
        (self.root / "changelog.d/a.md").write_text("### Unknown\n\n- Bad.\n")
        with self.assertRaises(ValueError):
            changelog.release("0.1.0", root=self.root)
        for path in (self.root / "changelog.d").glob("[ab].md"):
            path.unlink()
        with self.assertRaises(ValueError):
            changelog.release("0.1.0", root=self.root)

    def test_cli_prints_current_fragments_without_changes(self):
        root = SCRIPTS.parent
        paths = [root / "CHANGELOG.md", *sorted((root / "changelog.d").glob("*.md"))]
        before = {p: p.read_bytes() for p in paths}
        result = subprocess.run([sys.executable, str(SCRIPTS / "changelog.py"),
                                 "release", "0.1.0", "--date", "2026-10-28"],
                                capture_output=True, text=True, check=True)
        self.assertTrue(result.stdout.startswith("## 0.1.0"))
        self.assertIn("\n### ", result.stdout)
        self.assertEqual(before, {p: p.read_bytes() for p in paths})

    def test_all_target_archives_and_checksums(self):
        for item in ("README.md", "LICENSE", "NOTICE", "release-notes.md"):
            (self.root / item).write_text(f"Synthetic {item}\n")
        for target in packaging.TARGETS:
            with self.subTest(target=target):
                binary = "dutchman-print" + (".exe" if "windows" in target else "")
                path = self.root / "target" / target / "release" / binary
                path.parent.mkdir(parents=True)
                path.write_bytes(b"synthetic binary\n")
                path.chmod(0o755)
                app = path.with_name(path.name.replace("print", "print-app"))
                app.write_bytes(b"synthetic binary\n")
                (path.parent / packaging.NOTICES).write_text(f"Synthetic texts for {target}\n")
                (path.parent / packaging.RUST_NOTICES).write_text("Synthetic library texts\n")
                archive = packaging.package(target, "0.1.0", self.root)
                prefix = f"dutchman-print-0.1.0-{target}/"
                expected = {prefix + p for p in (binary, app.name, "README.md", "LICENSE", "NOTICE", "CHANGELOG.md",
                                                 "THIRD-PARTY-NOTICES.txt", "RUST-LIBRARY-NOTICES.html")}
                if archive.suffix == ".zip":
                    with zipfile.ZipFile(archive) as contents:
                        self.assertEqual(set(contents.namelist()), expected)
                        notes = contents.read(prefix + "CHANGELOG.md")
                else:
                    with tarfile.open(archive) as contents:
                        self.assertEqual(set(contents.getnames()), expected)
                        self.assertEqual(contents.getmember(prefix + binary).mode & 0o111, 0o111)
                        notes = contents.extractfile(prefix + "CHANGELOG.md").read()
                self.assertEqual(notes, (self.root / "release-notes.md").read_bytes())
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                self.assertEqual(archive.with_name(archive.name + ".sha256").read_text(),
                                 f"{digest}  {archive.name}\n")

    def test_a_candidate_archive_folder_and_checksum_carry_the_full_version(self):
        for item in ("README.md", "LICENSE", "NOTICE", "release-notes.md"):
            (self.root / item).write_text(f"Synthetic {item}\n")
        for target in packaging.TARGETS:
            name, binary, filename = packaging.names(target, "0.1.0-rc.1")
            self.assertEqual(name, f"dutchman-print-0.1.0-rc.1-{target}")
            path = self.root / "target" / target / "release" / binary
            path.parent.mkdir(parents=True)
            for program in packaging.programs(target):
                path.with_name(program).write_bytes(b"synthetic binary\n")
            for notices in (packaging.NOTICES, packaging.RUST_NOTICES):
                (path.parent / notices).write_text("Synthetic texts\n")
            archive = packaging.package(target, "0.1.0-rc.1", self.root)
            self.assertEqual(archive.name, filename)
            self.assertTrue(all(member.startswith(f"{name}/") for member in packaging.contents(archive)))
            self.assertTrue(archive.with_name(filename + ".sha256").read_text().endswith(f"  {filename}\n"))
        # test_release_workflow.py checks the installers beside the archives.
        with self.assertRaisesRegex(ValueError, "is missing .*rc.1.*AppImage"):
            packaging.verify("0.1.0-rc.1", self.root)

    def test_package_refuses_a_binary_without_its_license_texts(self):
        for item in ("README.md", "LICENSE", "NOTICE", "release-notes.md"):
            (self.root / item).write_text(f"Synthetic {item}\n")
        path = self.root / "target" / packaging.TARGETS[0] / "release/dutchman-print"
        path.parent.mkdir(parents=True)
        path.write_bytes(b"synthetic binary\n")
        with self.assertRaisesRegex(ValueError, "Missing or empty package input: .*dutchman-print-app"):
            packaging.package(packaging.TARGETS[0], "0.1.0", self.root)
        path.with_name("dutchman-print-app").write_bytes(b"synthetic binary\n")
        with self.assertRaisesRegex(ValueError, "Missing or empty package input: .*THIRD-PARTY-NOTICES.txt"):
            packaging.package(packaging.TARGETS[0], "0.1.0", self.root)
        (path.parent / packaging.NOTICES).write_text("Synthetic texts\n")
        with self.assertRaisesRegex(ValueError, "Missing or empty package input: .*RUST-LIBRARY-NOTICES.html"):
            packaging.package(packaging.TARGETS[0], "0.1.0", self.root)

    def test_package_refuses_a_windows_program_that_needs_the_visual_c_runtime(self):
        windows, linux = "x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"
        for target, binary, refused in ((windows, "dutchman-print.exe", True), (windows, "dutchman-print-app.exe", True),
                                        (linux, "dutchman-print", False)):
            with tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                built = root / "target" / target / "release"
                built.mkdir(parents=True)
                for program in packaging.programs(target):
                    (built / program).write_bytes(b"MZ")
                (built / binary).write_bytes(b"MZ\0VCRUNTIME140.dll\0")
                for path in (built / packaging.NOTICES, built / packaging.RUST_NOTICES, root / "README.md",
                             root / "LICENSE", root / "NOTICE", root / "release-notes.md"):
                    path.write_text("synthetic\n", encoding="utf-8")
                if refused:
                    with self.assertRaisesRegex(ValueError, "Visual C"):
                        packaging.package(target, "1.2.3", root)
                else:
                    packaging.package(target, "1.2.3", root)

    def test_package_refuses_missing_inputs_and_invalid_version(self):
        with self.assertRaises(ValueError):
            packaging.package(packaging.TARGETS[0], "0.1.0", self.root)
        with self.assertRaises(ValueError):
            packaging.package(packaging.TARGETS[0], "../oops", self.root)
        for version in ("0.1.0-rc", "0.1.0-rc.0", "0.1.0-rc.0x", "0.1.0-beta.1", "0.1.0-rc.1\n"):
            with self.subTest(version), self.assertRaisesRegex(ValueError, "X.Y.Z-rc.N"):
                packaging.names(packaging.TARGETS[0], version)


if __name__ == "__main__":
    unittest.main()
