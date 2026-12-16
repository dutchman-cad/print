"""Which CI jobs a pull request runs, and what stops a release."""

import importlib.util
import os
from pathlib import Path
import unittest
from unittest import mock


def load(name: str):
    path = Path(__file__).resolve().parents[1] / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


scope = load("ci-scope")
release = load("require-green-main")


class Scope(unittest.TestCase):
    def run_scope(self, files="src/a.rs", diff="", labels="", event="pull_request"):
        answers = {"gh": labels, "--name-only": files, "--function-context": diff}

        def out(*command):
            return answers["gh" if command[0] == "gh" else command[2]]

        env = {"GITHUB_EVENT_NAME": event, "GITHUB_REPOSITORY": "o/r", "PR": "1"}
        with mock.patch.dict(os.environ, env), mock.patch.object(scope, "out", out):
            return scope.scope()

    def test_an_ordinary_pull_request_runs_the_short_list(self):
        self.assertEqual(self.run_scope(diff="+    let a = 1;"), (False, False))

    def test_main_runs_everything(self):
        self.assertEqual(self.run_scope(event="push"), (True, True))

    def test_the_label_runs_everything(self):
        self.assertEqual(self.run_scope(labels="bug\nfull-ci\n"), (True, True))
        self.assertEqual(self.run_scope(labels="not-full-ci\n"), (False, False))

    def test_platform_code_runs_everything(self):
        for line in (
            "+#[cfg(windows)]",
            " #[cfg(not(unix))]",
            '+    if cfg!(target_os = "macos") {',
            "+use std::os::unix::fs::PermissionsExt;",
            '-    let name = "dutchman.exe";',
        ):
            self.assertEqual(self.run_scope(diff=line), (True, True), line)
        self.assertEqual(self.run_scope(diff="+#[cfg(test)]"), (False, False))

    def test_build_and_ci_files_run_everything(self):
        for name in ("Cargo.lock", "crates/a/Cargo.toml", ".github/workflows/ci.yml"):
            self.assertEqual(self.run_scope(files=name), (True, True), name)

    def test_fuzz_files_run_the_fuzz_check_only(self):
        for name in ("fuzz/fuzz_targets/a.rs", "fuzz/Cargo.toml", "fuzz/Cargo.lock"):
            self.assertEqual(self.run_scope(files=name), (False, True), name)

    def test_a_function_the_fuzz_targets_call_runs_the_fuzz_check(self):
        diff = " pub fn fuzz_parse(data: &[u8]) {\n+    parse(data);"
        self.assertEqual(self.run_scope(diff=diff), (False, True))

    def test_an_unreadable_change_runs_everything(self):
        env = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_REPOSITORY": "o/r", "PR": "1"}
        with mock.patch.dict(os.environ, env), mock.patch.object(scope, "out", side_effect=OSError):
            self.assertEqual(scope.scope(), (True, True))


class Release(unittest.TestCase):
    green_run = {"status": "completed", "conclusion": "success", "html_url": "u"}

    def test_a_green_run_passes(self):
        jobs = [{"name": "test", "conclusion": "success"}]
        self.assertIsNone(release.problem([self.green_run], jobs))

    def test_anything_else_stops_the_release(self):
        green = [{"name": "test", "conclusion": "success"}]
        coverage = [*green, {"name": "coverage", "conclusion": "failure"}]
        self.assertIn("never ran", release.problem([], []))
        self.assertIn("still queued", release.problem([{**self.green_run, "status": "queued"}], green))
        self.assertIn("coverage", release.problem([self.green_run], coverage))
        cancelled = {**self.green_run, "conclusion": "cancelled"}
        self.assertIn("cancelled", release.problem([cancelled], green))


if __name__ == "__main__":
    unittest.main()
