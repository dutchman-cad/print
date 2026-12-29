#!/usr/bin/env python3
"""Validate release YAML syntax and the draft-only safeguards (requires PyYAML)."""

from pathlib import Path
import re
import subprocess
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github/workflows/release.yml"
# Anything else in the job that can write could publish, replace, or tag.
DRAFT_ACTIONS = {"actions/checkout", "actions/download-artifact"}
DRAFT_GH = [("gh", "api"), ("gh", "release")]
# Every installer is built before its job uploads dist.
INSTALLERS = {
    "build": ('scripts/package-appimage.sh "$TARGET" "$VERSION"',
              'python3 scripts/package-deb.py "$TARGET" "$VERSION"',
              'python3 scripts/windows-installer.py "$VERSION"'),
    "macos": ('scripts/macos-dmg.sh "$VERSION"',),
}
# A candidate is always a pre-release and a final version never is.
PRERELEASE = """
prerelease=false
if [[ "$VERSION" == *-* ]]; then
  prerelease=true
fi
gh release create "$tag" """


def check(text: str) -> None:
    # BaseLoader keeps GitHub's `on` key as text rather than a YAML 1.1 boolean.
    workflow = yaml.load(text, Loader=yaml.BaseLoader)
    assert set(workflow["on"]) == {"push", "workflow_dispatch"}
    assert workflow["on"]["push"]["tags"] == ["v*"]
    assert workflow["permissions"] == {"contents": "read"}
    jobs = workflow["jobs"]
    writes = []
    creates = []
    for name, job in jobs.items():
        if job.get("permissions", {}).get("contents") == "write":
            writes.append(name)
        for step in job["steps"]:
            if "uses" in step:
                assert re.fullmatch(r"[^@]+@[a-f0-9]{40}", step["uses"]), step["uses"]
            run = step.get("run", "")
            if run:
                subprocess.run(["bash", "-n"], input=run, text=True, check=True)
            assert "gh release edit" not in run
            if "gh release create" in run:
                creates.append(name)
                assert {"--draft", "--latest=false", "--verify-tag"} <= set(run.split())
                assert "--draft=" not in run
            if "cargo build" in run:
                assert "--locked" in run.split()
                # The installers carry the command line program and the one behind the icon.
                assert "--bin dutchman-print --bin dutchman-print-app " in run, name
                # Each target's license texts are written before its archive is packed.
                assert re.search(r'^ *python3 scripts/license-notices\.py ("\$target")\n'
                                 r' *python3 scripts/package-release\.py \1 "\$VERSION"$',
                                 run, re.IGNORECASE | re.MULTILINE), name
            # Without the commit's time, every file in the Debian package would date from 1970.
            if "package-deb.py" in run:
                assert re.search(r"SOURCE_DATE_EPOCH=.*--format=%ct.*\n *export SOURCE_DATE_EPOCH\n"
                                 r" *python3 scripts/package-deb\.py", run), name
            if "uses" in step and "upload-artifact" in step["uses"]:
                assert step["with"]["overwrite"] == "true"
    for name, commands in INSTALLERS.items():
        steps = jobs[name]["steps"]
        upload = [index for index, step in enumerate(steps) if "upload-artifact" in step.get("uses", "")]
        before = "\n".join(step.get("run", "") for step in steps[:upload[-1]])
        assert len(upload) == 1 and steps[upload[0]]["with"]["path"] == "dist/*"
        for command in commands:
            assert re.search("^ *" + re.escape(command), before, re.MULTILINE), command
    assert writes == creates == ["draft-release"]
    draft = jobs["draft-release"]
    assert set(draft["needs"]) == {"metadata", "build", "macos"}
    assert draft["if"] == "startsWith(github.ref, 'refs/tags/v')"
    # The job runs only after its needs pass, unless its own condition or steps ignore failures.
    for job in jobs.values():
        assert not any("continue-on-error" in item for item in (job, *job["steps"]))
    green = [step for step in jobs["metadata"]["steps"]
             if step.get("run") == "python3 scripts/require-green-main.py"]
    assert len(green) == 1 and green[0]["if"] == draft["if"]
    assert jobs["build"]["needs"] == jobs["macos"]["needs"] == "metadata"
    runs = [step["run"] for step in draft["steps"] if "run" in step]
    assert runs[0] == 'python3 scripts/package-release.py verify "$VERSION"' and len(runs) == 2
    assert {step["uses"].split("@")[0] for step in draft["steps"] if "uses" in step} <= DRAFT_ACTIONS
    assert re.findall(r"\b(gh) (\w+)", runs[1]) == DRAFT_GH
    assert not re.search(r"--method|-X|--field|--raw-field|--input|\s-[fF]\b|\bgit\b|\bcurl\b", runs[1])
    assert draft["env"]["VERSION"] == "${{ needs.metadata.outputs.version }}"
    assert PRERELEASE in runs[1] and '--prerelease="$prerelease"' in runs[1].split()
    # Two settings and the flag with its value: nothing else sets or passes the flag.
    assert runs[1].count("prerelease") == 4 and "VERSION=" not in runs[1]
    targets = {item["target"] for item in jobs["build"]["strategy"]["matrix"]["include"]}
    packing = next(step for step in jobs["macos"]["steps"] if step.get("name") == "Build and package")
    targets |= set(re.findall(r"[a-z0-9_]+-apple-darwin", packing["run"]))
    packaged = re.search(r"^TARGETS = \((.*?)^\)", (ROOT / "scripts/package-release.py").read_text(),
                         re.DOTALL | re.MULTILINE)
    assert targets == set(re.findall(r'"([^"]+)"', packaged[1])), targets


if __name__ == "__main__":
    check(WORKFLOW.read_text())
    print("Release YAML and draft safeguards passed.")
