#!/usr/bin/env python3
"""Stop a release whose commit has no completely green CI run on main."""

import json
import os
import subprocess
import sys


def problem(runs: list[dict], jobs: list[dict]) -> str | None:
    """Why this commit may not be released, or None. `jobs` are those of the newest run."""
    if not runs:
        return "CI never ran on main for this commit"
    run = runs[0]
    if run["status"] != "completed":
        return f"CI on main is still {run['status']}: {run['html_url']}"
    # Coverage may fail without failing the run, so the jobs are read too.
    red = [job["name"] for job in jobs if job["conclusion"] != "success"]
    if run["conclusion"] != "success" or red:
        return f"CI on main is not green ({', '.join(red) or run['conclusion']}): {run['html_url']}"
    return None


def api(path: str) -> dict:
    repository = os.environ["GITHUB_REPOSITORY"]
    command = ["gh", "api", f"repos/{repository}/actions/{path}"]
    return json.loads(subprocess.run(command, check=True, capture_output=True, text=True).stdout)


def main() -> None:
    commit = os.environ["GITHUB_SHA"]
    query = f"workflows/ci.yml/runs?head_sha={commit}&branch=main&event=push"
    runs = api(query)["workflow_runs"]
    jobs = api(f"runs/{runs[0]['id']}/jobs?filter=latest&per_page=100")["jobs"] if runs else []
    why = problem(runs, jobs)
    if why:
        sys.exit(f"{why}\nFinish or rerun it, then rerun this release.")
    print(f"CI is green on main for {commit}.")


if __name__ == "__main__":
    main()
