"""CI, the mutation run and the release build use one Rust version, raised on purpose.

A floating "stable" changed the compiler under a release, and its new clippy blocked every pull
request on the day it came out.
"""
from pathlib import Path
import re
import unittest

WORKFLOWS = Path(__file__).parents[2] / ".github/workflows"
# The oldest version that must work, and the one that cargo-fuzz needs.
OTHERS = {"1.89", "nightly"}


class RustVersion(unittest.TestCase):
    def test_every_workflow_names_the_same_version(self):
        found = {}
        for path in sorted(WORKFLOWS.glob("*.yml")):
            text = path.read_text("utf-8")
            for step in re.split(r"^ *- ", text, flags=re.M):
                match = re.search(r"dtolnay/rust-toolchain@(\S+)", step)
                if not match:
                    continue
                version = match[1]
                # A release pins the action itself by commit, and names the version beside it.
                if re.fullmatch(r"[0-9a-f]{40}", version):
                    given = re.search(r"^ *toolchain: (\S+)$", step, re.M)
                    self.assertIsNotNone(given, f"{path.name}: name the toolchain")
                    version = given[1]
                if version not in OTHERS:
                    found.setdefault(version, set()).add(path.name)
        self.assertEqual(len(found), 1, found)
        version, files = found.popitem()
        self.assertRegex(version, r"^\d+\.\d+\.\d+$")
        self.assertLessEqual({"ci.yml", "release.yml"}, files)


if __name__ == "__main__":
    unittest.main()
