"""The guide's release promises, run against the workflow's own shell steps with fake git and gh."""

import hashlib
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest import mock
import zipfile

import yaml

from release_files import add_installers

SCRIPTS = Path(__file__).resolve().parents[1]
ROOT = SCRIPTS.parent


def load(name: str):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


packaging = load("package-release")
checker = load("check-release-workflow")
green = load("require-green-main")
TEXT = checker.WORKFLOW.read_text()


def step(job: str, name: str) -> str:
    steps = yaml.load(TEXT, Loader=yaml.BaseLoader)["jobs"][job]["steps"]
    return next(item["run"] for item in steps if item.get("name") == name)


class Folder(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir=ROOT)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def fake(self, name: str, script: str) -> None:
        path = self.root / "bin" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/bash\n" + script)
        path.chmod(0o755)

    def bash(self, script: str, **env: str) -> subprocess.CompletedProcess:
        path = f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}"
        return subprocess.run(["bash", "-c", script], cwd=self.root, capture_output=True,
                              text=True, env={**os.environ, "PATH": path, **env})


class Version(Folder):
    def run_step(self, tag: str, version: str = "0.1.0") -> subprocess.CompletedProcess:
        (self.root / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')
        (self.root / "CHANGELOG.md").write_text("# Changelog\n\n## Unreleased\n")
        (self.root / "changelog.d").mkdir(exist_ok=True)
        (self.root / "changelog.d/a.md").write_text("### Docs\n\n- First.\n")
        (self.root / "scripts").mkdir(exist_ok=True)
        shutil.copy(SCRIPTS / "changelog.py", self.root / "scripts")
        self.fake("git", '[[ "$*" == "show -s --format=%cs HEAD" ]] && echo 2026-10-28\n')
        return self.bash(step("metadata", "Check version and assemble notes"),
                         GITHUB_REF=f"refs/tags/{tag}", GITHUB_REF_NAME=tag,
                         GITHUB_OUTPUT=str(self.root / "output"))

    def test_a_matching_tag_gets_notes_dated_by_its_commit(self):
        result = self.run_step("v0.1.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "output").read_text(), "version=0.1.0\n")
        self.assertEqual((self.root / "release-notes.md").read_text(),
                         "## 0.1.0 (2026-10-28)\n\n### Docs\n\n- First.\n")

    def test_another_version_is_refused(self):
        result = self.run_step("v0.2.0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must match the Cargo.toml version", result.stderr)

    def test_a_pre_release_tag_of_a_final_version_is_refused(self):
        result = self.run_step("v0.1.0-rc.1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must match the Cargo.toml version", result.stderr)

    def test_a_pre_release_version_is_refused(self):
        for version in ("0.1.0-rc", "0.1.0-rc.", "0.1.0-rc.0", "0.1.0-rc.01", "0.1.0-rc.0x",
                        "0.1.0-rc1", "0.1.0-rc.1.2", "0.1.0-beta.1", "0.1.0-rc.1+build"):
            with self.subTest(version):
                result = self.run_step(f"v{version}", version)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("X.Y.Z-rc.N", result.stderr)

    def test_a_candidate_tag_gets_notes_with_its_full_version_and_keeps_fragments(self):
        result = self.run_step("v0.1.0-rc.1", "0.1.0-rc.1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "output").read_text(), "version=0.1.0-rc.1\n")
        self.assertEqual((self.root / "release-notes.md").read_text(),
                         "## 0.1.0-rc.1 (2026-10-28)\n\n### Docs\n\n- First.\n")
        self.assertTrue((self.root / "changelog.d/a.md").is_file())

    def test_a_candidate_version_refuses_every_other_tag(self):
        for tag in ("v0.1.0", "v0.1.0-rc.2", "v0.1.0-rc.10", "v0.2.0-rc.1", "v0.1.0-rc"):
            with self.subTest(tag):
                result = self.run_step(tag, "0.1.0-rc.1")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("expected v0.1.0-rc.1", result.stderr)


class Draft(Folder):
    def run_step(self, existing: str = "", status: int = 0,
                 version: str = "0.1.0") -> tuple[int, str, str]:
        (self.root / "dist").mkdir()
        (self.root / "dist/a.zip").write_text("a")
        self.fake("gh", 'echo "$*" >> calls\n'
                  f'if [[ "$1" == api ]]; then printf "%s" "{existing}"; exit {status}; fi\n')
        result = self.bash(step("draft-release", "Create draft release"),
                           VERSION=version, GITHUB_REPOSITORY="o/r")
        return result.returncode, result.stderr, (self.root / "calls").read_text()

    def test_creates_one_unpublished_draft_for_the_existing_tag(self):
        code, error, calls = self.run_step()
        self.assertEqual(code, 0, error)
        self.assertIn("release create v0.1.0 --draft --latest=false --verify-tag", calls)
        self.assertIn("--notes-file release-notes.md dist/a.zip", calls)

    def test_a_final_version_is_never_a_pre_release(self):
        code, error, calls = self.run_step()
        self.assertEqual(code, 0, error)
        self.assertIn(" --prerelease=false ", calls)
        self.assertNotIn("--prerelease=true", calls)

    def test_a_candidate_is_a_draft_pre_release_and_never_latest(self):
        code, error, calls = self.run_step(version="0.1.0-rc.1")
        self.assertEqual(code, 0, error)
        self.assertIn("release create v0.1.0-rc.1 --draft --latest=false --verify-tag "
                      "--prerelease=true --title Dutchman Print 0.1.0-rc.1 ", calls)

    def test_an_existing_release_is_refused(self):
        code, error, calls = self.run_step(existing="https://example.invalid/draft")
        self.assertNotEqual(code, 0)
        self.assertIn("A release already exists for this tag", error)
        self.assertNotIn("release create", calls)

    def test_an_unanswered_lookup_creates_nothing(self):
        code, _, calls = self.run_step(status=1)
        self.assertNotEqual(code, 0)
        self.assertNotIn("release create", calls)


class GreenMain(unittest.TestCase):
    def run_main(self, runs: list[dict]) -> list[str]:
        asked = []

        def api(path: str) -> dict:
            asked.append(path)
            return {"workflow_runs": runs, "jobs": [{"name": "test", "conclusion": "success"}]}

        with mock.patch.dict(os.environ, {"GITHUB_SHA": "abc"}), mock.patch.object(green, "api", api):
            green.main()
        return asked

    def test_only_a_push_to_main_counts(self):
        run = {"id": 7, "status": "completed", "conclusion": "success", "html_url": "u"}
        asked = self.run_main([run])
        self.assertEqual(asked[0], "workflows/ci.yml/runs?head_sha=abc&branch=main&event=push")

    def test_a_commit_that_is_not_on_main_is_refused(self):
        with self.assertRaisesRegex(SystemExit, "never ran on main"):
            self.run_main([])


class Archives(Folder):
    def setUp(self):
        super().setUp()
        for item in ("README.md", "LICENSE", "NOTICE", "release-notes.md"):
            (self.root / item).write_text(f"Synthetic {item}\n")
        for target in packaging.TARGETS:
            path = self.root / "target" / target / "release" / "any"
            path.parent.mkdir(parents=True)
            for program in packaging.programs(target):
                path.with_name(program).write_bytes(b"synthetic binary\n")
                path.with_name(program).chmod(0o644)
            (path.parent / packaging.NOTICES).write_text(f"Synthetic texts for {target}\n")
            (path.parent / packaging.RUST_NOTICES).write_text("Synthetic library texts\n")
            packaging.package(target, "0.1.0", self.root)
        add_installers(packaging, self.root, "0.1.0")
        self.linux = self.archive(packaging.TARGETS[0])

    def archive(self, target: str) -> Path:
        return self.root / "dist" / packaging.names(target, "0.1.0")[2]

    def refused(self, message: str) -> None:
        with self.assertRaisesRegex(ValueError, message):
            packaging.verify("0.1.0", self.root)

    def rewrite(self, mode: int = 0o755, skip: str = "", notes: bytes = b"",
                program: str = "dutchman-print") -> None:
        """Rebuild the Linux archive with a correct checksum but wrong contents."""
        name = packaging.names(packaging.TARGETS[0], "0.1.0")[0]
        members = packaging.contents(self.linux)
        with tarfile.open(self.linux, "w:gz") as output:
            for path, (old, data) in members.items():
                if path == f"{name}/{skip}":
                    continue
                if notes and path.endswith("/CHANGELOG.md"):
                    data = notes
                info = tarfile.TarInfo(path)
                info.size, info.mode = len(data), mode if path == f"{name}/{program}" else old
                output.addfile(info, io.BytesIO(data))
        self.linux.with_name(self.linux.name + ".sha256").write_bytes(
            packaging.checksum_line(self.linux))

    def test_complete_archives_pass_even_if_the_build_was_not_executable(self):
        packaging.verify("0.1.0", self.root)
        name = packaging.names(packaging.TARGETS[0], "0.1.0")[0]
        for program in packaging.programs(packaging.TARGETS[0]):
            self.assertEqual(packaging.contents(self.linux)[f"{name}/{program}"][0], 0o755)

    def test_a_program_that_is_not_executable_is_refused(self):
        for program in packaging.programs(packaging.TARGETS[0]):
            self.rewrite(mode=0o644, program=program)
            self.refused(f"{program} is not executable")
            self.rewrite(program=program)

    def test_missing_files_and_other_notes_are_refused(self):
        self.rewrite(notes=b"Other notes\n")
        self.refused("differs from the release notes")
        self.rewrite(skip="LICENSE")
        self.refused("missing, extra, or empty files")

    def test_an_archive_without_the_license_texts_is_refused(self):
        self.rewrite(skip="THIRD-PARTY-NOTICES.txt")
        self.refused("missing, extra, or empty files")

    def test_an_archive_without_the_standard_library_texts_is_refused(self):
        self.rewrite(skip="RUST-LIBRARY-NOTICES.html")
        self.refused("missing, extra, or empty files")

    def test_a_missing_checksum_archive_or_extra_file_is_refused(self):
        checksum = self.linux.with_name(self.linux.name + ".sha256")
        kept = checksum.read_bytes()
        checksum.unlink()
        self.refused("is missing .*sha256")
        checksum.write_bytes(kept)
        extra = self.root / "dist/extra"
        extra.write_text("x")
        self.refused("unexpected .*extra")
        extra.unlink()
        self.linux.unlink()
        self.refused("is missing .*linux")

    def test_a_checksum_of_other_bytes_or_another_archive_is_refused(self):
        checksum = self.linux.with_name(self.linux.name + ".sha256")
        checksum.write_text(f"{hashlib.sha256(b'other').hexdigest()}  {self.linux.name}\n")
        self.refused("does not match this file")
        checksum.write_bytes(packaging.checksum_line(self.archive(packaging.TARGETS[1])))
        self.refused("does not match this file")

    def test_a_damaged_archive_is_refused(self):
        for target in (packaging.TARGETS[0], packaging.TARGETS[-1]):
            with self.subTest(target=target):
                archive = self.archive(target)
                kept = archive.read_bytes()
                archive.write_bytes(b"not an archive")
                line = archive.with_name(archive.name + ".sha256")
                line.write_bytes(packaging.checksum_line(archive))
                self.refused("cannot be read")
                archive.write_bytes(kept)
                line.write_bytes(packaging.checksum_line(archive))

    def test_a_missing_or_damaged_installer_is_refused(self):
        for name, kind in packaging.installers("0.1.0").items():
            with self.subTest(name):
                path = self.root / "dist" / name
                line = path.with_name(name + ".sha256")
                kept = path.read_bytes()
                path.unlink()
                self.refused("is missing")
                path.write_bytes(kept + b"x")
                self.refused("does not match this file")
                for damaged in (b"", b"<html>Not found</html>"):
                    path.write_bytes(damaged)
                    line.write_bytes(packaging.checksum_line(path))
                    self.refused(f"{name}: is not a complete {kind}")
                path.write_bytes(kept)
                line.write_bytes(packaging.checksum_line(path))
        packaging.verify("0.1.0", self.root)

    def test_an_update_file_of_another_appimage_is_refused(self):
        path = self.root / "dist/dutchman-print-0.1.0-x86_64.AppImage"
        path.write_bytes(path.read_bytes() + b" newer")
        path.with_name(path.name + ".sha256").write_bytes(packaging.checksum_line(path))
        self.refused("AppImage.zsync: is not a complete AppImage update file")

    def test_a_windows_checksum_line_ends_with_a_plain_newline(self):
        def windows(path, text, encoding=None, errors=None, newline=None):
            return path.write_bytes(text.replace("\n", newline or "\r\n").encode())

        with mock.patch.object(Path, "write_text", windows):
            archive = packaging.package("x86_64-pc-windows-msvc", "0.1.0", self.root)
        line = archive.with_name(archive.name + ".sha256").read_bytes()
        self.assertEqual(line, packaging.checksum_line(archive))
        self.assertNotIn(b"\r", line)
        with zipfile.ZipFile(archive) as contents:
            self.assertIsNone(contents.testzip())


class Safeguards(unittest.TestCase):
    def test_the_workflow_passes(self):
        checker.check(TEXT)

    def test_a_workflow_that_breaks_a_promise_is_refused(self):
        guard = "        if: startsWith(github.ref, 'refs/tags/v')\n"
        verify = '        run: python3 scripts/package-release.py verify "$VERSION"\n'
        create = '          gh release create "$tag" --draft'
        for name, old, new in (
            ("publishes", create, create + "=false"),
            ("dates the Debian package 1970", "          export SOURCE_DATE_EPOCH\n", ""),
            ("publishes later", create, '          gh api -X PATCH "$url"\n' + create),
            ("marks as latest", "--latest=false", "--latest"),
            ("creates the tag", " --verify-tag", ""),
            ("drafts a candidate as final", ' --prerelease="$prerelease"', ""),
            ("marks a final as a pre-release", '--prerelease="$prerelease"', "--prerelease"),
            ("starts as a pre-release", "prerelease=false", "prerelease=true"),
            ("never marks a pre-release", "prerelease=true", "prerelease=false"),
            ("reverses the pre-release test", '"$VERSION" == *-*', '"$VERSION" != *-*'),
            ("marks every version later", create, "          prerelease=true\n" + create),
            ("skips the main check", "python3 scripts/require-green-main.py", "true"),
            ("skips the main check on tags", guard, "        if: github.ref == 'refs/heads/main'\n"),
            ("ignores a red main", guard, guard + "        continue-on-error: true\n"),
            ("skips the archive check", verify, "        run: ls dist\n"),
            ("drops a target", "            target: aarch64-unknown-linux-gnu",
             "            target: x86_64-unknown-linux-gnu"),
            ("drops a Mac target", "for target in aarch64-apple-darwin x86_64-apple-darwin",
             "for target in aarch64-apple-darwin"),
            ("ignores Cargo.lock", "cargo build --release --locked", "cargo build --release"),
            ("packs without the license texts",
             '          python3 scripts/license-notices.py "$TARGET"\n', ""),
            ("packs a Mac target without the license texts",
             '            python3 scripts/license-notices.py "$target"\n', ""),
            ("skips the AppImage", '          scripts/package-appimage.sh "$TARGET" "$VERSION"\n', ""),
            ("skips the Windows installer", "run: python3 scripts/windows-installer.py", "run: ls"),
            ("skips the disk image", '          scripts/macos-dmg.sh "$VERSION"', '          ls'),
            ("leaves out the icon program", " --bin dutchman-print-app", ""),
            ("cannot upload again", "          overwrite: true\n", "          overwrite: false\n"),
            ("drafts without the Mac builds", "needs: [metadata, build, macos]",
             "needs: [metadata, build]"),
            ("drafts after a failure", "    if: startsWith(github.ref, 'refs/tags/v')\n    runs-on",
             "    if: always()\n    runs-on"),
        ):
            with self.subTest(name):
                self.assertIn(old, TEXT)
                with self.assertRaises((AssertionError, KeyError)):
                    checker.check(TEXT.replace(old, new, 1))


if __name__ == "__main__":
    unittest.main()
