"""Models for scripts/try-real-solidcraft-models.sh, and what is measured in the sliced G-code.

Every design is made here from SolidCraft commands. Sizes are in millimetres.
"""
import io
import json
import math
import os
import pathlib
import re
import struct
import subprocess
import sys
import zipfile
from xml.etree import ElementTree

TOLERANCE = 0.5
# The first layer of both print profiles is 0.2 mm. A part whose first wall is higher is in the air.
FIRST_LAYER = 0.35
BEDS = {"orcaslicer": (256, 256), "prusaslicer": (180, 180)}
# What Print says when a part does not fit.
TOO_WIDE = ("left out 1 of 2 parts", "does not fit on the bed", "No part fits completely")
RAISED = "above the lowest object in this 3MF"


def box(name, size, corner=(0, 0, 0), **more):
    length, width, height = size
    return {"command": "solid.box", "params": {
        "length": length, "width": width, "height": height, "corner": list(corner),
        "operation": "new", "body_name": name, **more}}


def hole(x, y):
    return {"command": "solid.cylinder", "params": {
        "radius": 3, "height": 7, "base": [x, y, -1], "operation": "cut"}}


def component(name):
    return {"command": "component.create", "params": {"name": name, "parent": "root"}}


# File name, commands, and the size of each part that stands alone, as (x, y, z).
PLATE = box("Plate", (60, 40, 5))
POST = box("Post", (10, 10, 25), (20, 10, 5))
MODELS = {
    "plate": ("plate", [PLATE, hole(10, 10), hole(50, 30)], [(60, 40, 5)]),
    "tall": ("tall", [box("Tall", (6, 6, 80))], [(6, 6, 80)]),
    "bodies": ("bodies", [box("One", (20, 20, 5)), box("Two", (10, 10, 12), (40, 0, 0))],
               [(20, 20, 5), (10, 10, 12)]),
    "stack": ("stack", [PLATE, POST], [(60, 40, 30)]),
    "assembly": ("assembly", [component("Base"), box("Base", (30, 20, 5)),
                              component("Peg"), box("Peg", (8, 8, 20), (50, 0, 0))],
                 [(30, 20, 5), (8, 8, 20)]),
    # One component with two bodies, exported as one object with parts.
    "together": ("together", [component("Unit"), PLATE, POST], [(60, 40, 30)]),
    "inches": ("inches", [{"command": "document.units", "params": {"units": "in"}},
                          box("Inches", ("1 in", "0.5 in", "0.25 in"))], [(25.4, 12.7, 6.35)]),
    "far": ("far", [box("Far", (20, 15, 10), (5000, -3000, 0))], [(20, 15, 10)]),
    "below": ("below", [box("Below", (20, 15, 10), (0, 0, -30))], [(20, 15, 10)]),
    "above": ("above", [box("Above", (20, 15, 10), (0, 0, 40))], [(20, 15, 10)]),
    # One part is longer than any bed, and must never be left out without a word.
    "wide": ("wide", [box("One", (20, 20, 5), (0, 40, 0)), box("Long", (400, 10, 2))], None),
    # A file name cannot hold a slash; the body's name does.
    "names": ('Halter "Größe" (A&B)', [box('Halter "Größe" 1/2', (20, 15, 10))], [(20, 15, 10)]),
}


def design(name, folder):
    """The SolidCraft script that makes one model and exports it both ways."""
    file, commands, _ = MODELS[name]
    objects = {"objects": "component"} if name == "together" else {}
    return {"commands": [
        *commands,
        {"command": "file.export_3mf", "params": {"path": str(folder / f"{file}.3mf"), **objects}},
        {"command": "file.export_stl", "params": {"path": str(folder / f"{file}.stl")}},
    ]}


def spans(points):
    """The size of the box around some points."""
    points = list(points)
    return tuple(max(axis) - min(axis) for axis in zip(*points)) if points else (0, 0, 0)


def file_size(path):
    """What the exported file itself holds: its size, and its number of objects."""
    data = pathlib.Path(path).read_bytes()
    if path.suffix == ".stl":
        count = struct.unpack_from("<I", data, 80)[0]
        numbers = [struct.unpack_from("<12f", data, 84 + 50 * i)[3:] for i in range(count)]
        return spans(n[i:i + 3] for n in numbers for i in (0, 3, 6)), 1
    root = ElementTree.fromstring(zipfile.ZipFile(io.BytesIO(data)).read("3D/3dmodel.model"))
    scale = {"millimeter": 1, "inch": 25.4}[root.get("unit", "millimeter")]
    tags = {name: [e for e in root.iter() if e.tag.endswith("}" + name)] for name in ("vertex", "item")}
    # SolidCraft writes no transforms, so the vertices are where the parts are.
    size = spans(tuple(scale * float(v.get(a)) for a in "xyz") for v in tags["vertex"])
    return size, len(tags["item"])


OUTER = re.compile(r"(outer wall|external perimeter|overhang (wall|perimeter))", re.I)
WORD = re.compile(r"([A-Z])\s*(-?\d*\.?\d+)")


def walls(gcode):
    """The closed outer walls in G-code, as (low x, low y, high x, high y, z), line width included."""
    x = y = z = e = 0.0
    height = None
    width = 0.42
    relative = relative_e = outer = False
    loops, loop = [], []

    def close():
        if len(loop) > 1:
            xs, ys = zip(*loop)
            half = width / 2
            level = z if height is None else height
            loops.append((min(xs) - half, min(ys) - half, max(xs) + half, max(ys) + half, level))
        loop.clear()

    for line in gcode.splitlines():
        line = line.strip()
        if line.startswith(";"):
            if found := re.match(r";\s*(?:TYPE|FEATURE):\s*(.*)", line):
                close()
                outer = bool(OUTER.search(found[1]))
            elif found := re.match(r";\s*(?:Z|Z_HEIGHT):\s*([\d.]+)", line):
                close()
                height = float(found[1])
            elif found := re.match(r";\s*(?:WIDTH|LINE_WIDTH):\s*([\d.]+)", line):
                width = float(found[1])
            continue
        command, _, rest = line.split(";")[0].partition(" ")
        if command in ("G90", "G91"):
            relative = command == "G91"
        if command in ("M82", "M83"):
            relative_e = command == "M83"
        words = {key: float(value) for key, value in WORD.findall(rest)}
        if command == "G92":
            e = words.get("E", e)
        if command not in ("G0", "G1", "G2", "G3"):
            continue
        start = (x, y)
        base = (x, y, z) if relative else (0, 0, 0)
        x = base[0] + words["X"] if "X" in words else x
        y = base[1] + words["Y"] if "Y" in words else y
        z = base[2] + words["Z"] if "Z" in words else z
        pushed = words.get("E", 0.0 if relative_e else e) - (0.0 if relative_e else e)
        e = e if relative_e else words.get("E", e)
        if (x, y) == start:
            continue
        if outer and pushed > 0:
            if not loop:
                loop.append(start)
            loop.append((x, y))
        else:
            close()
    close()
    return loops


def parts(loops):
    """Walls whose outlines touch, seen from above, are one part: (size, box, lowest wall)."""
    groups = []
    for loop in loops:
        low_x, low_y, high_x, high_y, z = loop
        merged = [low_x, low_y, high_x, high_y, z, z]
        apart = []
        for group in groups:
            if (group[0] <= merged[2] and merged[0] <= group[2]
                    and group[1] <= merged[3] and merged[1] <= group[3]):
                merged = [min(merged[0], group[0]), min(merged[1], group[1]),
                          max(merged[2], group[2]), max(merged[3], group[3]),
                          min(merged[4], group[4]), max(merged[5], group[5])]
            else:
                apart.append(group)
        groups = [*apart, merged]
    return [((g[2] - g[0], g[3] - g[1], g[5]), tuple(g[:4]), g[4]) for g in groups]


def same(size, wanted):
    """Whether two sizes agree, also when the slicer turned the part by a quarter."""
    a, b = (*sorted(size[:2]), size[2]), (*sorted(wanted[:2]), wanted[2])
    return all(abs(p - q) <= TOLERANCE for p, q in zip(a, b))


def turned(size, degrees):
    """The size of the box around a rectangular part after turning it on the bed."""
    c, s = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
    return size[0] * c + size[1] * s, size[0] * s + size[1] * c, size[2]


def all_turned(found, wanted):
    """Whether one angle for the whole model explains every size. OrcaSlicer 2.0.0 turns a model
    while it arranges the bed. The box around a round part stays the same."""
    if len(found) != len(wanted):
        return False
    for tenth in range(1, 900):
        left = [size for size, _, _ in found]
        for size in wanted:
            other = turned(size, tenth / 10)
            match = next((x for x in left if same(x, other) or same(x, size)), None)
            if match is None:
                break
            left.remove(match)
        if not left:
            return True
    return False


def problems(gcode, wanted, bed):
    """What is different from the design, in plain words."""
    found = parts(walls(gcode))
    if not found:
        return ["no outer wall found in the G-code"]
    if all_turned(found, wanted):
        wanted = [size for size, _, _ in found]
    result = []
    text = " and ".join(" x ".join(f"{v:.2f}" for v in size) for size, _, _ in found)
    left = [size for size, _, _ in found]
    for size in wanted:
        match = next((other for other in left if same(other, size)), None)
        if match is None:
            result.append(f"no part of {size} mm; the G-code has {text}")
        else:
            left.remove(match)
    if left and not result:
        result.append(f"more parts than designed: {text}")
    for _, (low_x, low_y, high_x, high_y), lowest in found:
        if lowest > FIRST_LAYER:
            result.append(f"a part starts in the air, at {lowest:.2f} mm")
        if low_x < 0 or low_y < 0 or high_x > bed[0] or high_y > bed[1]:
            result.append(f"a part is off the bed: x {low_x:.1f} to {high_x:.1f}, y {low_y:.1f} to {high_y:.1f}")
    return result


def sliced_text(folder):
    """The G-code and the preview of a finished slicer run."""
    archive = folder / "sliced.3mf"
    if archive.is_file():
        with zipfile.ZipFile(archive) as file:
            return (file.read("Metadata/plate_1.gcode").decode("utf-8", "replace"),
                    "Metadata/plate_1.png" in file.namelist())
    text = (folder / "sliced.gcode").read_text("utf-8", "replace")
    return text, "thumbnail begin" in text


def object_names(gcode):
    names = re.findall(r"^; (?:start )?printing object,? (.*?)(?: id:.*|, unique label id.*)?$", gcode, re.M)
    names += re.findall(r"^M486 A(.*)$", gcode, re.M)
    return sorted(set(names))


def verdict(found, note):
    """A difference that Print told the person about is not a silent one."""
    if not found:
        return "pass"
    return "told" if RAISED in (note or "") else "FAIL"


def try_file(program, slicer, path, wanted, capture):
    """Prepares one file through Print and measures what the slicer made."""
    capture.mkdir(parents=True)
    pathlib.Path("capture").write_text(str(capture))
    run = subprocess.run([program, "check", slicer, "--prepare", str(path), "--json"],
                         capture_output=True, text=True, timeout=300)
    row = {"slicer": slicer, "file": path.name}
    try:
        estimate = json.loads(run.stdout)["estimate"] or {}
    except (ValueError, KeyError, TypeError):
        if wanted is None and any(text in run.stderr for text in TOO_WIDE):
            return {**row, "result": "pass", "problems": []}
        return {**row, "result": "refused", "problems": [run.stderr.strip()[:900]]}
    if wanted is None:
        return {**row, "result": "FAIL", "problems": ["a part that fits on no bed was not refused"],
                "estimate": estimate}
    gcode, preview = sliced_text(capture)
    found = problems(gcode, wanted, BEDS[slicer])
    result = verdict(found, estimate.get("note"))
    missing = [key for key in ("seconds", "filament_mm", "layers") if not estimate.get(key)]
    if missing:
        found.append("the estimate has no " + ", ".join(missing))
        result = "FAIL"
    return {**row, "result": result, "problems": found, "estimate": estimate, "preview": preview,
            "names": object_names(gcode)}


def main(program, solidcraft, slicers, chosen):
    work = pathlib.Path.cwd()
    models = work / "models"
    models.mkdir()
    rows = []
    for name in chosen:
        file, _, wanted = MODELS[name]
        script = work / f"{name}.json"
        script.write_text(json.dumps(design(name, models), ensure_ascii=False), "utf-8")
        run = subprocess.run([solidcraft, "run", str(script)], capture_output=True, text=True, timeout=120)
        paths = [models / f"{file}.{ending}" for ending in ("3mf", "stl")]
        if run.returncode or not all(path.is_file() for path in paths):
            rows.append({"slicer": "SolidCraft", "file": file, "result": "FAIL",
                         "problems": [(run.stderr or run.stdout).strip()[-900:]]})
            show(rows[-1])
            continue
        for path in paths:
            size, objects = file_size(path)
            print(f"      {path.name}: {' x '.join(f'{v:.2f}' for v in size)} mm, objects: {objects}")
            if wanted and len(wanted) == 1 and not same(size, wanted[0]):
                rows.append({"slicer": "SolidCraft", "file": path.name, "result": "FAIL",
                             "problems": [f"the exported file is {size} mm, not {wanted[0]} mm"]})
                show(rows[-1])
            for slicer in slicers:
                capture = work / "sliced" / f"{slicer}-{name}-{path.suffix[1:]}"
                rows.append(try_file(program, slicer, path, wanted, capture))
                show(rows[-1])
    (work / "results.json").write_text(json.dumps(rows, indent=1, ensure_ascii=False), "utf-8")
    counts = {word: sum(row["result"] == word for row in rows) for word in ("pass", "told", "refused", "FAIL")}
    print(", ".join(f"{word}: {count}" for word, count in counts.items()))
    print(f"Details: {work / 'results.json'}")
    return 1 if counts["FAIL"] or counts["refused"] or not rows else 0


def show(row):
    estimate = row.get("estimate", {})
    print(f"{row['result']:8}{row['slicer']:12} {row['file']}  {estimate.get('seconds', '-')} s, "
          f"{estimate.get('layers', '-')} layers, preview: {row.get('preview', '-')}, names: {row.get('names', '-')}")
    for problem in row["problems"]:
        print(f"        {problem}")
    sys.stdout.flush()


if __name__ == "__main__":
    os.umask(0o077)
    sys.exit(main(sys.argv[1], sys.argv[2], sys.argv[3].split(","), sys.argv[4:] or list(MODELS)))
