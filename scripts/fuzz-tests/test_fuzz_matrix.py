"""Regression checks for missing, stale and duplicate scheduled targets."""

import importlib.util
from pathlib import Path
import unittest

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
