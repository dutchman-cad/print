"""License notices from synthetic cargo metadata and crate folders; no cargo or network access."""

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]
SCRIPT = SCRIPTS / "license-notices.py"
spec = importlib.util.spec_from_file_location("license_notices", SCRIPT)
licenses = importlib.util.module_from_spec(spec)
spec.loader.exec_module(licenses)
REGISTRY = "registry+https://example.invalid/index"


class LicenseNotices(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir=SCRIPTS.parent)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        (self.root / "LICENSE").write_text("Print's own Apache text\n")
        self.packages, self.nodes = [], {}
        self.crate("dutchman-print", "Apache-2.0", {}, source=None)

    def crate(self, name, expression="MIT", files=None, parent="dutchman-print", kinds=(None,),
              version="1.0.0", source=REGISTRY, folder=None):
        folder = folder or self.root / "crates" / f"{name}-{version}"
        folder.mkdir(parents=True)
        for path, text in ({"LICENSE": f"Text of {name}\n"} if files is None else files).items():
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            (folder / path).write_bytes(text if isinstance(text, bytes) else text.encode())
        self.packages.append({"id": name, "name": name, "version": version, "license": expression,
                              "license_file": None, "source": source,
                              "repository": f"https://example.invalid/{name}",
                              "manifest_path": str(folder / "Cargo.toml")})
        self.nodes[name] = {"id": name, "deps": []}
        if name != parent:
            self.nodes[parent]["deps"].append(
                {"pkg": name, "dep_kinds": [{"kind": kind, "target": None} for kind in kinds]})

    def metadata(self):
        return {"packages": self.packages, "resolve": {"nodes": list(self.nodes.values())},
                "workspace_members": ["dutchman-print"], "workspace_root": str(self.root)}

    def notices(self):
        return licenses.notices(self.metadata(), "synthetic-target")

    def refused(self, message):
        with self.assertRaisesRegex(ValueError, message):
            self.notices()

    def test_lists_each_crate_with_its_license_and_notice_files(self):
        self.crate("one", files={"LICENSE-MIT": "MIT words\n", "NOTICE": "Made by one\n",
                                 "vendor/c/COPYING": "Words for c\n", "src/license.rs": "code\n"})
        text = self.notices()
        self.assertIn("one 1.0.0\n  License: MIT\n  Repository: https://example.invalid/one\n"
                      "  Text 1: LICENSE-MIT\n  Text 2: NOTICE\n  Text 3: vendor/c/COPYING\n", text)
        for words in ("synthetic-target", "MIT words", "Made by one", "Words for c"):
            self.assertIn(words, text)
        self.assertNotIn("code", text)
        self.assertNotIn("dutchman-print 1.0.0", text)

    def test_identical_texts_appear_once_even_with_other_line_endings(self):
        self.crate("one", files={"LICENSE": "Shared words\nsecond line\n"})
        self.crate("two", files={"LICENSE": "Shared words\r\nsecond line"})
        text = self.notices()
        self.assertEqual(text.count("Shared words"), 1)
        self.assertEqual(text.count("  Text 1: LICENSE"), 2)

    def test_a_text_that_is_not_utf_8_is_kept(self):
        self.crate("one", files={"LICENSE": "Copyright \u00a9 One\n".encode("latin-1")})
        self.assertIn("Copyright \u00a9 One", self.notices())

    def test_a_missing_or_empty_text_is_refused(self):
        # Neither a notice nor the license of bundled code is the crate's own license.
        for number, files in enumerate(({}, {"LICENSE": " \n"}, {"NOTICE": "Made by me\n"},
                                        {"vendor/c/LICENSE": "Words for c\n"})):
            with self.subTest(files=files):
                self.setUp()
                self.crate(f"bare{number}", files=files)
                self.refused(f"bare{number} 1.0.0: MIT: has no license text")

    def test_a_reviewed_exception_covers_one_version_and_gives_its_reason(self):
        (name, version), reason = next(iter(licenses.NO_TEXT.items()))
        self.crate(name, "Apache-2.0", {}, version=version)
        text = self.notices()
        self.assertIn(f"  Note: {reason}\n  Text 1: Apache License 2.0", text)
        self.assertIn("Print's own Apache text", text)
        self.packages[-1]["version"] = version + "1"
        self.refused(f"{name} {version}1: Apache-2.0: has no license text")

    def test_packaged_mqtt_client_includes_the_apache_license_text(self):
        import tomllib
        lock = tomllib.loads((SCRIPTS.parent / "Cargo.lock").read_text())
        package = next(p for p in lock["package"] if p["name"] == "rumqttc")
        self.crate("rumqttc", "Apache-2.0", {}, version=package["version"])
        text = self.notices()
        self.assertIn(f"rumqttc {package['version']}\n  License: Apache-2.0", text)
        self.assertIn("Text 1: Apache License 2.0", text)
        self.assertIn("Print's own Apache text", text)

    def test_every_exception_has_a_reason(self):
        self.assertTrue(all(reason.strip() for reason in licenses.NO_TEXT.values()))

    def test_no_license_expression_is_refused(self):
        self.crate("silent", None)
        self.refused("silent 1.0.0: has no license expression")

    def test_gpl_family_licenses_are_never_allowed_and_come_first(self):
        self.crate("another", "Unknown-1.0")
        for number, expression in enumerate(("GPL-3.0-only", "LGPL-2.1-or-later", "AGPL-3.0",
                                             "MIT OR GPL-2.0", "MIT OR Apache-2.0 OR LGPL-2.1-or-later")):
            self.crate(f"copyleft{number}", expression)
        with self.assertRaises(ValueError) as caught:
            self.notices()
        lines = str(caught.exception).splitlines()[1:]
        self.assertEqual([line.split()[0] for line in lines],
                         [f"copyleft{number}" for number in range(5)] + ["another"])
        self.assertIn("never allowed", lines[0])

    def test_license_expressions(self):
        for expression, expected in (("MIT OR Apache-2.0", True), ("MIT/Apache-2.0", True),
                                     ("MIT OR Unknown-1.0", True), ("Unknown-1.0 OR MIT", True),
                                     ("MIT AND Unknown-1.0", False), ("Unknown-1.0 AND MIT", False),
                                     ("(MIT OR Unknown-1.0) AND ISC", True),
                                     ("MIT OR ISC AND Unknown-1.0", True),
                                     ("Apache-2.0 WITH Unknown-exception", False), ("mit", False)):
            with self.subTest(expression):
                self.assertEqual(licenses.allowed(expression), expected)
        for expression in ("", "MIT OR", "(MIT", "MIT)", "MIT ISC", "OR MIT"):
            with self.subTest(expression), self.assertRaises(ValueError):
                licenses.allowed(expression)

    def test_dev_and_build_dependencies_are_left_out(self):
        self.crate("one")
        self.crate("tester", "GPL-3.0-only", {}, kinds=("dev",))
        self.crate("builder", None, {}, kinds=("build",))
        self.crate("under-builder", None, {}, parent="builder")
        self.crate("both", kinds=("build", None))
        self.crate("deep", parent="one")
        self.assertEqual([item["name"] for item in licenses.linked(self.metadata())],
                         ["both", "deep", "one"])
        self.assertNotIn("tester", self.notices())

    def test_the_order_does_not_depend_on_the_metadata_order(self):
        for name in ("zeta", "alpha", "mid"):
            self.crate(name, files={"NOTICE": f"By {name}\n", "LICENSE": f"Text of {name}\n"})
        first = self.notices()
        self.packages.reverse()
        self.nodes = dict(reversed(self.nodes.items()))
        self.nodes["dutchman-print"]["deps"].reverse()
        self.assertEqual(self.notices(), first)
        self.assertLess(first.index("alpha 1.0.0"), first.index("mid 1.0.0"))
        self.assertLess(first.index("mid 1.0.0"), first.index("zeta 1.0.0"))

    def test_a_git_crate_uses_the_files_at_its_repository_root_and_no_higher(self):
        checkout = self.root / "checkout"
        self.crate("shared", files={}, source="git+https://example.invalid/shared",
                   folder=checkout / "crates/shared")
        (checkout / ".git").mkdir()
        self.refused("shared 1.0.0: MIT: has no license text")
        (checkout / "LICENSE").write_text("Repository words\n")
        (checkout / "NOTICE").write_text("Repository notice\n")
        text = self.notices()
        self.assertIn("  Text 1: LICENSE (repository)\n  Text 2: NOTICE (repository)", text)
        self.assertNotIn("Print's own", text)

    def test_the_command_writes_the_file_or_names_the_crate(self):
        self.crate("one")
        saved, output = self.root / "metadata.json", self.root / "out/THIRD-PARTY-NOTICES.txt"
        command = [sys.executable, str(SCRIPT), "synthetic-target", "--metadata", str(saved),
                   "--output", str(output), "--sysroot", str(self.root / "rust")]
        page = self.root / "rust/share/doc/rust/COPYRIGHT-library.html"
        page.parent.mkdir(parents=True)
        page.write_bytes(b"<p>Library words</p>\r\n")
        saved.write_text(json.dumps(self.metadata()))
        subprocess.run(command, check=True, capture_output=True)
        self.assertEqual(output.read_bytes(), self.notices().encode())
        self.assertEqual(output.with_name("RUST-LIBRARY-NOTICES.html").read_bytes(), page.read_bytes())
        output.unlink()
        self.crate("copyleft", "GPL-3.0-only")
        saved.write_text(json.dumps(self.metadata()))
        result = subprocess.run(command, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("copyleft 1.0.0: GPL-3.0-only", result.stderr)
        self.assertFalse(output.exists())

    def test_a_toolchain_without_library_notices_is_refused(self):
        page = self.root / "share/doc/rust/COPYRIGHT-library.html"
        with self.assertRaisesRegex(ValueError, "no standard library notices"):
            licenses.rust_notices(self.root)
        page.parent.mkdir(parents=True)
        page.write_text(" \n")
        with self.assertRaisesRegex(ValueError, "no standard library notices"):
            licenses.rust_notices(self.root)


if __name__ == "__main__":
    unittest.main()
