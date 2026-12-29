"""The README's install steps name the files the release scripts make; nothing is built."""

import importlib.util
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("package_release", ROOT / "scripts/package-release.py")
packaging = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packaging)

VERSION = "0.1.0"


def section(text: str, heading: str) -> str:
    """Text under a heading, up to the next one of the same or a higher level."""
    level = heading.index(" ")
    _, found, rest = f"\n{text}".partition(f"\n{heading}\n")
    if not found:
        raise AssertionError(f"README.md has no '{heading}' heading.")
    return re.split(rf"^#{{1,{level}}} ", rest, maxsplit=1, flags=re.MULTILINE)[0]


class ReadmeInstallTests(unittest.TestCase):
    def setUp(self):
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.app = section(readme, "## Install")
        self.install = section(readme, "## Install the command line program")

    def test_the_table_lists_every_installer_and_no_other(self):
        listed = re.findall(r"^\|[^|]*\| `([^`]+)` \|$", self.app, re.MULTILINE)
        made = [name for name in packaging.installers(VERSION) if not name.endswith(".zsync")]
        self.assertEqual(sorted(name.replace("VERSION", VERSION) for name in listed), sorted(made))

    def test_the_table_lists_every_archive_and_no_other(self):
        listed = re.findall(r"^\|[^|]*\| `([^`]+)` \|$", self.install, re.MULTILINE)
        made = [packaging.names(target, VERSION)[2] for target in packaging.TARGETS]
        self.assertEqual(sorted(name.replace("VERSION", VERSION) for name in listed), sorted(made))

    def test_the_commands_use_real_folder_and_program_names(self):
        for heading, system in (("### Linux", "linux"), ("### macOS", "apple"), ("### Windows", "windows")):
            with self.subTest(heading):
                steps = section(self.install, heading)
                folders = re.findall(r'^\$?name ?= ?"?([^"\s]+)"?$', steps, re.MULTILINE)
                made = {folder: (binary, archive.removeprefix(folder))
                        for folder, binary, archive in
                        (packaging.names(target, VERSION) for target in packaging.TARGETS if system in target)}
                self.assertEqual(len(folders), 1)
                folder = folders[0].replace("VERSION", VERSION)
                self.assertIn(folder, made)
                binary, extension = made[folder]
                self.assertIn(f'"$name{extension}.sha256"', steps)
                self.assertRegex(steps, rf'"\$name[/\\]{re.escape(binary)}"')

    def test_the_linux_requirement_matches_the_build_image(self):
        # Debian 12 (bookworm) has glibc 2.36. Change the README together with the image.
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        images = set(re.findall(r"^ *container: (debian:\S+)$", workflow, re.MULTILINE))
        self.assertEqual(images, {"debian:bookworm"})
        self.assertIn("built on Debian 12 and need glibc 2.36", section(self.install, "### Linux"))


if __name__ == "__main__":
    unittest.main()
