"""Regression checks for missing, stale and duplicate scheduled targets."""

import importlib.util
from pathlib import Path
import unittest
import re
import tomllib

SPEC = importlib.util.spec_from_file_location(
    "check_fuzz_matrix", Path(__file__).resolve().parents[1] / "check-fuzz-matrix.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class FuzzMatrixTests(unittest.TestCase):
    def check_targets(self, targets):
        MODULE.check(
            {"bin": [{"name": "alpha"}, {"name": "beta"}]},
            {"jobs": {"fuzz": {"strategy": {"matrix": {"target": targets}}}}},
        )

    def test_order_does_not_matter(self):
        self.check_targets(["beta", "alpha"])

    def test_missing_target(self):
        with self.assertRaisesRegex(ValueError, "update matrix.target"):
            self.check_targets(["alpha"])

    def test_stale_target(self):
        with self.assertRaises(ValueError):
            self.check_targets(["alpha", "beta", "old"])

    def test_duplicate_target(self):
        with self.assertRaises(ValueError):
            self.check_targets(["alpha", "beta", "beta"])

    def test_local_runner_covers_manifest(self):
        root = Path(__file__).resolve().parents[2]
        manifest = tomllib.loads((root / "fuzz/Cargo.toml").read_text())
        runner = (root / "scripts/fuzz-run.sh").read_text()
        match = re.search(r"^targets=\(([^)]*)\)", runner, re.MULTILINE)
        self.assertIsNotNone(match)
        targets = match.group(1).split()
        self.assertEqual(len(targets), len(set(targets)))
        self.assertEqual(set(targets), {entry["name"] for entry in manifest["bin"]})
