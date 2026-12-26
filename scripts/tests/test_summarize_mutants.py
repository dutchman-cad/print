"""Synthetic checks for combining the two mutation matrices."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class MutationSummaryTests(unittest.TestCase):
    def setUp(self):
        scratch = ROOT / ".lane"
        scratch.mkdir(exist_ok=True)
        self.root = Path(tempfile.mkdtemp(prefix="mutation-summary-", dir=scratch))
        self.artifacts = self.root / "shards"
        for prefix in ("mutants", "mutants-dispatch"):
            artifact = self.artifacts / f"{prefix}-0"
            (artifact / "mutants.out").mkdir(parents=True)
            (artifact / "mutants-exit-code.txt").write_text("2\n")
            (artifact / "mutants.out/missed.txt").write_text(f"{prefix} missed\n")

    def summarize(self, result="success", dispatch_count=1, groups=None):
        return subprocess.run(
            [sys.executable, str(ROOT / "scripts/summarize-mutants.py"),
             str(self.artifacts), *(groups or ["mutants=1", f"mutants-dispatch={dispatch_count}"])],
            cwd=self.root,
            env={**os.environ, "MATRIX_RESULT": result,
                 "GITHUB_STEP_SUMMARY": str(self.root / "summary.md")},
            capture_output=True, text=True, timeout=30,
        )

    def test_combines_both_matrices_with_advisory_misses(self):
        result = self.summarize()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            (self.root / "mutants.out/missed.txt").read_text(),
            "mutants missed\nmutants-dispatch missed\n",
        )
        self.assertIn("| Missed | 2 |", (self.root / "summary.md").read_text())

    def test_original_single_matrix_invocation_still_works(self):
        result = self.summarize(groups=["1"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "mutants.out/missed.txt").read_text(),
                         "mutants missed\n")

    def test_missing_dispatch_shard_fails(self):
        result = self.summarize(dispatch_count=2)
        self.assertEqual(result.returncode, 1)
        self.assertIn("mutants-dispatch shard 1 failed or did not finish.", result.stderr)

    def test_tool_error_in_dispatch_fails(self):
        (self.artifacts / "mutants-dispatch-0/mutants-exit-code.txt").write_text("1\n")
        result = self.summarize()
        self.assertEqual(result.returncode, 1)
        self.assertIn("mutants-dispatch shard 0 failed or did not finish.", result.stderr)

    def test_failed_baseline_is_explicit_in_summary(self):
        (self.artifacts / "mutants-dispatch-0/mutants-exit-code.txt").write_text("4\n")
        result = self.summarize()
        self.assertEqual(result.returncode, 1)
        line = ("mutants-dispatch shard 0: unmutated baseline failed; "
                "no mutations were tested. See its job log.")
        self.assertIn(line, (self.root / "summary.md").read_text())
        self.assertIn(line, result.stderr)

    def test_unsuccessful_matrix_fails_even_with_artifacts(self):
        result = self.summarize(result="failure")
        self.assertEqual(result.returncode, 1)
        self.assertIn("A shard matrix did not succeed.", result.stderr)


if __name__ == "__main__":
    unittest.main()
