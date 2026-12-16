import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("lockfiles", Path(__file__).resolve().parents[1] / "check-lockfiles.py")
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class LockfilesTest(unittest.TestCase):
    def test_missing_fuzz_lock(self):
        with patch.object(Path, "read_text", return_value="[workspace]"), \
             patch.object(Path, "glob", return_value=[]), \
             patch.object(Path, "exists", return_value=False):
            errors = MODULE.check(Path("synthetic"))
        self.assertIn("fuzz/Cargo.lock: missing; generate with Cargo and commit it", errors)

    def test_direct_edge_required_even_when_transitive_package_exists(self):
        manifest = {"package": {"name": "fuzz"}, "dependencies": {"tokio": "1"}}
        lock = {"package": [{"name": "fuzz"}, {"name": "tokio"}]}
        self.assertIn("tokio", MODULE.check_manifest(manifest, {}, lock)[0])
        lock["package"][0]["dependencies"] = ["tokio 1.0.0"]
        self.assertEqual([], MODULE.check_manifest(manifest, {}, lock))

    def test_local_offset_requires_libc(self):
        manifest = {"package": {"name": "app"}, "dependencies": {"time": {"features": ["local-offset"]}}}
        lock = {"package": [{"name": "app", "dependencies": ["time"]}, {"name": "time"}]}
        self.assertIn("time/local-offset", MODULE.check_manifest(manifest, {}, lock)[0])
        lock["package"][1]["dependencies"] = ["libc"]
        self.assertEqual([], MODULE.check_manifest(manifest, {}, lock))

    def test_workspace_alias_target_and_dev_dependencies(self):
        workspace = {"workspace": {"dependencies": {"clock": {"package": "time", "features": ["local-offset"]}}}}
        manifest = {"package": {"name": "app"}, "target": {"cfg(unix)": {"dev-dependencies": {"clock": {"workspace": True}}}}}
        lock = {"package": [{"name": "app", "dependencies": ["time"]}, {"name": "time", "dependencies": ["libc"]}]}
        self.assertEqual([], MODULE.check_manifest(manifest, workspace, lock))


if __name__ == "__main__":
    unittest.main()
