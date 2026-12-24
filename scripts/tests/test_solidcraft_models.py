"""The measuring in try_real_solidcraft_models.py, with G-code made here."""
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).parents[1]
sys.path.insert(0, str(SCRIPTS))
import try_real_solidcraft_models as models  # noqa: E402

# How the two slicers mark walls, heights and widths, and whether extrusion is relative.
STYLES = {
    "prusaslicer": (";TYPE:External perimeter", ";TYPE:Solid infill", ";Z:{}", ";WIDTH:0.45", False),
    "orcaslicer": ("; FEATURE: Outer wall", "; FEATURE: Sparse infill", "; Z_HEIGHT: {}", "; LINE_WIDTH: 0.45", True),
}


def sliced(boxes, style="prusaslicer"):
    """G-code for boxes: (x, y, low z, length, width, height), in layers of 0.2 mm."""
    wall, other, height, width, relative = STYLES[style]
    lines = ["G90", "M83" if relative else "M82", "G92 E0"]
    e = 0
    layers = sorted({round(low + 0.2 * n, 2) for _, _, low, _, _, high in boxes for n in range(1, round(high / 0.2) + 1)})
    for z in layers:
        lines += [height.format(z), f"G1 Z{z} F600"]
        if style == "orcaslicer":
            # A lift between parts must not count as height.
            lines += ["G91", "G1 Z0.4", "G90"]
        for x, y, low, length, breadth, high in boxes:
            if not low < z <= low + high + 0.01:
                continue
            half = 0.225
            left, front, right, back = x + half, y + half, x + length - half, y + breadth - half
            lines += [wall, width, f"G1 X{left} Y{front} F9000"]
            for px, py in ((right, front), (right, back), (left, back), (left, front)):
                e += 1
                lines.append(f"G1 X{px} Y{py} E{1 if relative else e}")
            # Infill and a purge line do not count, wherever they are.
            lines += [other, "G1 X-20 Y-5", f"G1 X400 Y-5 E{1 if relative else e}"]
    return "\n".join(lines)


class Measure(unittest.TestCase):
    def check(self, boxes, wanted, *expected):
        for style in STYLES:
            found = models.problems(sliced(boxes, style), wanted, models.BEDS[style])
            self.assertEqual(len(found), len(expected), found)
            for problem, text in zip(found, expected):
                self.assertIn(text, problem)

    def test_parts_as_designed_have_no_problems(self):
        self.check([(50, 50, 0, 60, 40, 5)], [(60, 40, 5)])
        # Turned by a quarter, and rounded to whole layers.
        self.check([(50, 50, 0, 12.7, 25.4, 6.4)], [(25.4, 12.7, 6.35)])
        self.check([(20, 20, 0, 20, 20, 5), (90, 20, 0, 10, 10, 12)], [(10, 10, 12), (20, 20, 5)])
        # Turned as a whole while arranging, so every box grows by the same angle.
        self.check([(50, 50, 0, 22.17, 22.17, 5), (90, 20, 0, 11.09, 11.09, 12)], [(20, 20, 5), (10, 10, 12)])
        # A round part does not grow.
        self.check([(50, 50, 0, 22.17, 22.17, 5), (90, 20, 0, 8, 8, 12)], [(20, 20, 5), (8, 8, 12)])
        # A hole in a plate, and a post on a plate, are not parts of their own.
        self.check([(50, 50, 0, 60, 40, 5), (60, 60, 0, 6, 6, 5)], [(60, 40, 5)])
        self.check([(50, 50, 0, 60, 40, 5), (70, 60, 5, 10, 10, 25)], [(60, 40, 30)])

    def test_growing_by_different_angles_is_not_a_turn(self):
        found = models.problems(
            sliced([(50, 50, 0, 22.17, 22.17, 5), (90, 20, 0, 14, 14, 12)]), [(20, 20, 5), (10, 10, 12)], (180, 180))
        self.assertEqual(len(found), 2, found)

    def test_differences_are_named(self):
        self.check([(50, 50, 0, 1, 0.6, 0.2)], [(25.4, 12.7, 6.35)], "no part of (25.4")
        self.check([(50, 50, 0, 20, 20, 5)], [(20, 20, 5), (10, 10, 12)], "no part of (10, 10, 12)")
        self.check([(50, 50, 0, 60, 40, 5), (70, 60, 0, 10, 10, 25)], [(60, 40, 30)], "no part of (60")
        self.check([(20, 20, 0, 20, 20, 5), (90, 20, 0, 9, 9, 5)], [(20, 20, 5)], "more parts than designed")
        self.check([(50, 50, 40, 20, 15, 10)], [(20, 15, 10)], "no part of", "in the air, at 40.20 mm")
        self.check([(-30, 50, 0, 20, 15, 10)], [(20, 15, 10)], "off the bed")
        self.assertEqual(models.problems("G1 X5 E1", [(1, 1, 1)], (9, 9)), ["no outer wall found in the G-code"])

    def test_a_difference_is_silent_unless_print_named_the_raised_object(self):
        note = 'Object "Post" starts 5 mm above the lowest object in this 3MF. The slicer'
        self.assertEqual(models.verdict([], None), "pass")
        self.assertEqual(models.verdict(["x"], note), "told")
        self.assertEqual(models.verdict(["x"], "STL files have no units"), "FAIL")
        source = (SCRIPTS.parent / "crates/dutchman-print/src/slicer/placement.rs").read_text("utf-8")
        self.assertIn(models.RAISED, source)

    def test_object_names_are_read_from_both_kinds_of_comment(self):
        text = "; printing object Größe 1/2 id:0 copy 0\nM486 APost\n; start printing object, unique label id: 7\n"
        self.assertIn("Größe 1/2", models.object_names(text))
        self.assertIn("Post", models.object_names(text))


# Stand-ins: they make, copy and "slice" boxes, and read each other's files.
FAKES = {
    "solidcraft-cli": """
import json, pathlib, sys, zipfile
sys.path.insert(0, SCRIPTS)
import struct
if sys.argv[1] == "--version":
    sys.exit(print("solidcraft-cli 0.0.0"))
boxes = []
for step in json.load(open(sys.argv[2], encoding="utf-8"))["commands"]:
    p = step["params"]
    if step["command"] == "solid.box":
        size = [float(v.split()[0]) * 25.4 if isinstance(v, str) else v for v in (p["length"], p["width"], p["height"])]
        boxes.append((p["corner"], size))
    if step["command"].startswith("file.export"):
        corners = [[[c[i] + s[i] * (n >> i & 1) for i in range(3)] for n in range(8)] for c, s in boxes]
        if p["path"].endswith("3mf"):
            text = '<model unit="millimeter" xmlns="x"><resources>' + "".join(
                '<object id="%d">' % i + "".join('<vertex x="%s" y="%s" z="%s"/>' % tuple(v) for v in vs) + "</object>"
                for i, vs in enumerate(corners)) + "</resources><build>" + "<item/>" * len(corners) + "</build></model>"
            with zipfile.ZipFile(p["path"], "w") as file:
                file.writestr("3D/3dmodel.model", text)
        else:
            triangles = [vs[i:i + 3] for vs in corners for i in range(6)]
            data = bytes(80) + struct.pack("<I", len(triangles))
            for t in triangles:
                data += struct.pack("<12fH", 0, 0, 0, *(v for q in t for v in q), 0)
            pathlib.Path(p["path"]).write_bytes(data)
""",
    "slicer": """
import pathlib, sys
sys.path.insert(0, SCRIPTS + "/tests")
import test_solidcraft_models as t
boxes = eval(pathlib.Path(sys.argv[1]).read_text())
pathlib.Path("sliced.gcode").write_text(t.sliced(boxes, sys.argv[2]))
""",
    "dutchman-print": """
import json, os, pathlib, subprocess, sys, tomllib
if sys.argv[1] == "--version":
    sys.exit(print("dutchman-print 0.0.0"))
sys.path.insert(0, SCRIPTS)
import try_real_solidcraft_models as m
config = tomllib.load(open(os.environ["DUTCHMAN_PRINT_CONFIG"], "rb"))
slicer, path = sys.argv[2], pathlib.Path(sys.argv[4])
if path.stem == "below":
    sys.exit("the slicer refused it")
wanted = next(w for f, _, w in m.MODELS.values() if f == path.stem)
job = pathlib.Path(os.environ["TMPDIR"], "job"); job.mkdir(exist_ok=True)
if path.name == "wide.3mf":
    sys.exit("PrusaSlicer left out 1 of 2 parts. Move them.")
boxes = [(20 + 70 * i, 20, 40 if path.stem == "above" else 0, *size) for i, size in enumerate(wanted or [(20, 20, 5)])]
(job / "boxes").write_text(repr(boxes))
subprocess.run([config["slicers"][slicer]["path"], "boxes", slicer], cwd=job, check=True)
print(json.dumps({"estimate": {"seconds": 9, "filament_mm": 9.0, "layers": 9}}))
""",
}


@unittest.skipUnless(sys.platform == "linux" and sys.version_info >= (3, 11), "needs bash and tomllib")
class WholeScript(unittest.TestCase):
    def test_the_script_runs_every_model_and_reports_what_differs(self):
        with tempfile.TemporaryDirectory(dir=SCRIPTS.parent) as folder:
            home = Path(folder)
            for name, text in FAKES.items():
                path = home / name
                path.write_text(f"#!{sys.executable}\nSCRIPTS = {str(SCRIPTS)!r}\n{text}", "utf-8")
                path.chmod(path.stat().st_mode | stat.S_IXUSR)
            for vendor in ("BBL", "OrcaFilamentLibrary"):
                (home / "profiles" / vendor).mkdir(parents=True)
            (home / "profiles/PrusaResearch.ini").write_text("")
            slicer, profiles = str(home / "slicer"), str(home / "profiles")
            env = {**os.environ, "HOME": folder, "SOLIDCRAFT": str(home / "solidcraft-cli"), "ORCA": slicer,
                   "PRUSA": slicer, "ORCA_PROFILES": profiles, "PRUSA_PROFILES": profiles,
                   "PYTHONDONTWRITEBYTECODE": "1"}
            script = [str(SCRIPTS / "try-real-solidcraft-models.sh"), str(home / "dutchman-print")]
            run = subprocess.run([*script, "prusaslicer"], env=env, capture_output=True, text=True, timeout=120)
            self.assertIn("pass: 19, told: 0, refused: 2, FAIL: 3", run.stdout, run.stdout + run.stderr)
            self.assertIn("a part starts in the air, at 40.20 mm", run.stdout)
            self.assertIn("the slicer refused it", run.stdout)
            self.assertEqual(run.returncode, 1)
            run = subprocess.run([*script, "all", "plate", "names"], env=env, capture_output=True, text=True, timeout=60)
            self.assertIn("pass: 8, told: 0, refused: 0, FAIL: 0", run.stdout, run.stdout + run.stderr)
            self.assertEqual(run.returncode, 0)
            run = subprocess.run([*script, "all", "nothing"], env=env, capture_output=True, text=True, timeout=60)
            self.assertEqual(run.returncode, 2)


if __name__ == "__main__":
    unittest.main()
