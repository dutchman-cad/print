#!/usr/bin/env python3
"""Extract route tables only; hand-complete a separate copy before publishing it.

Usage: python3 scripts/generate-openapi-skeleton.py > .lane/openapi-skeleton.json
Never overwrites docs/openapi.json. Python standard library only.
"""
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]


def routes(markdown):
    found = re.findall(r'^\| `(GET|POST|DELETE|PUT|PATCH|HEAD|OPTIONS) ([^`]+)` \|',
                       markdown, re.MULTILINE)
    if not found or len(found) != len(set(found)):
        raise ValueError("Route tables must be nonempty and contain no duplicates.")
    return {(method.lower(), path) for method, path in found}


def skeleton(markdown):
    paths = {}
    for method, path in sorted(routes(markdown)):
        paths.setdefault(path, {})[method] = {
            "summary": f"{method.upper()} {path}",
            "responses": {"default": {"description": "Complete from print-api.md."}},
            "parameters": [{"name": name, "in": "path", "required": True,
                            "schema": {"type": "string"}}
                           for name in re.findall(r'\{([^}]+)\}', path)],
        }
    return {"openapi": "3.1.0", "info": {"title": "Print job API", "version": "1"},
            "paths": paths}


if __name__ == "__main__":
    print(json.dumps(skeleton((ROOT / "docs/print-api.md").read_text()), indent=2))
