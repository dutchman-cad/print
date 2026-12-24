#!/usr/bin/env bash
# Tries an installed OrcaSlicer through Print with invented shapes. No printer and no network.
#
# Usage: scripts/try-real-orcaslicer.sh <dutchman-print program> [slice|plates|refusals|all]
#
# Uses the OrcaSlicer Flatpak. For another installation set ORCA to its program and
# ORCA_PROFILES to its folder of built-in presets (…/resources/profiles). Your own presets,
# settings and printers are never read: everything happens in a new folder under your home
# folder, which is kept for inspection. The slicer runs once at a time, for up to 5 minutes.
set -euo pipefail

program=${1:-}
part=${2:-all}
if [[ ! -x $program || ! $part =~ ^(slice|plates|refusals|all)$ ]]; then
    echo "Usage: scripts/try-real-orcaslicer.sh <dutchman-print program> [slice|plates|refusals|all]" >&2
    exit 2
fi
program=$(realpath "$program")
for tool in python3 timeout; do
    command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 2; }
done

work=$(mktemp -d "$HOME/print-orca-try.XXXXXX")
mkdir -p "$work"/{home,data,tmp,files} "$work"/presets/{system,user/default/{machine,process,filament}}
if [[ -n ${ORCA:-} ]]; then
    profiles=${ORCA_PROFILES:?Set ORCA_PROFILES to the folder with the built-in presets.}
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$(realpath "$ORCA")" >"$work/orca"
else
    id=
    for name in io.github.softfever.OrcaSlicer com.orcaslicer.OrcaSlicer; do
        if [[ -z $id ]] && flatpak info "$name" >/dev/null 2>&1; then id=$name; fi
    done
    [[ -n $id ]] || { echo "The OrcaSlicer Flatpak is not installed. Set ORCA and ORCA_PROFILES for another installation." >&2; exit 2; }
    profiles=$(flatpak info --show-location "$id")/files/share/OrcaSlicer/profiles
    printf '#!/bin/sh\nexec flatpak run --unshare=network --nodevice=all --filesystem="%s" --command=orca-slicer %s "$@"\n' "$work" "$id" >"$work/orca"
fi
chmod 700 "$work/orca"
# Only the vendors used here, as OrcaSlicer's own setup installs them.
for vendor in BBL Custom OrcaFilamentLibrary Prusa; do
    cp "$profiles/$vendor.json" "$work/presets/system/"
    cp -r "$profiles/$vendor" "$work/presets/system/"
done

export HOME=$work/home TMPDIR=$work/tmp DUTCHMAN_PRINT_DATA=$work/data
export DUTCHMAN_PRINT_CONFIG=$work/config.toml
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME DISPLAY WAYLAND_DISPLAY
cd "$work"

cat >shapes.py <<'PY'
"""Writes the shapes, a config, two presets, and complete presets for direct slicer runs."""
import json, math, pathlib, struct, zipfile

def prism(outline, height):
    n = len(outline)
    points = [(x, y, z) for z in (0, height) for x, y in outline]
    faces = []
    for i in range(n):
        j = (i + 1) % n
        faces += [(i, j, j + n), (i, j + n, i + n)]
    for i in range(1, n - 1):
        faces += [(0, i + 1, i), (n, n + i, n + i + 1)]
    return points, faces

def box(x, y, z):
    return prism([(0, 0), (x, 0), (x, y), (0, y)], z)

def circle(radius, middle, n=48):
    return [(middle + radius * math.cos(2 * math.pi * i / n), middle + radius * math.sin(2 * math.pi * i / n)) for i in range(n)]

def plate(size, height, radius, n=48):
    """A square plate with a round hole."""
    half, outer = size / 2, []
    for x, y in circle(1, 0, n):
        scale = half / max(abs(x), abs(y))
        outer.append((half + scale * x, half + scale * y))
    ring = outer + circle(radius, half, n)
    points = [(x, y, z) for z in (0, height) for x, y in ring]
    faces = []
    for i in range(n):
        j, a, b, c = (i + 1) % n, n, 2 * n, 3 * n
        faces += [(i, j, b + j), (i, b + j, b + i), (a + j, a + i, c + i), (a + j, c + i, c + j)]
        faces += [(i, a + j, j), (i, a + i, a + j), (b + i, b + j, c + j), (b + i, c + j, c + i)]
    return points, faces

def stl(name, mesh):
    points, faces = mesh
    data = bytearray(80) + struct.pack("<I", len(faces))
    for face in faces:
        data += struct.pack("<12fH", 0, 0, 0, *(v for corner in face for v in points[corner]), 0)
    pathlib.Path(name).write_bytes(data)

def project(name, items):
    objects = build = ""
    for number, ((points, faces), x) in enumerate(items, 1):
        objects += f'<object id="{number}" type="model"><mesh><vertices>'
        objects += "".join(f'<vertex x="{a:.5f}" y="{b:.5f}" z="{c:.5f}"/>' for a, b, c in points)
        objects += "</vertices><triangles>"
        objects += "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in faces)
        objects += "</triangles></mesh></object>"
        build += f'<item objectid="{number}" transform="1 0 0 0 1 0 0 0 1 {x} 50 0"/>'
    with zipfile.ZipFile(name, "w", zipfile.ZIP_DEFLATED) as file:
        file.writestr("[Content_Types].xml", '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>')
        file.writestr("_rels/.rels", '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>')
        file.writestr("3D/3dmodel.model", f'<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{objects}</resources><build>{build}</build></model>')

project("cube.3mf", [(box(10, 10, 6), 50)])
project("two.3mf", [(box(10, 10, 6), 50), (prism(circle(6, 6), 6), 90)])
project("large.3mf", [(box(180, 180, height), 300 * height) for height in (1, 2, 3)])
stl("plate.stl", plate(30, 2, 5))
stl("cylinder.stl", prism(circle(6, 6), 6))
stl("huge.stl", box(600, 600, 5))

own = pathlib.Path("presets/user/default")
accents = "PLA Weiß 210 °C"
(own / "filament/own.json").write_text(json.dumps({"name": accents, "inherits": "Generic PLA @System", "from": "User", "filament_settings_id": [accents]}))
(own / "process/orphan.json").write_text(json.dumps({"name": "Orphan", "inherits": "Gone", "from": "User"}))

(own / "machine/own.json").write_text(json.dumps({"name": "My A1", "inherits": "Bambu Lab A1 0.4 nozzle", "from": "User"}))

a1 = ("Bambu Lab A1", "Bambu Lab A1 0.4 nozzle", "0.20mm Standard @BBL A1", "Generic PLA @BBL A1")
p1s = ("Bambu Lab P1S", "Bambu Lab P1S 0.4 nozzle", "0.20mm Standard @BBL X1C", "Generic PLA")
klipper = ("Generic Klipper Printer", "MyKlipper 0.4 nozzle", "0.20mm Standard @MyKlipper", "Generic PLA @System")
printers = {
    "a1": a1, "p1s": p1s, "klipper": klipper,
    "own": ("My A1", "My A1") + a1[2:],
    "mk4s": ("MK4S", "Prusa MK4S 0.4 nozzle", "0.20mm SPEED @MK4S 0.4", "Prusa Generic PLA @MK4S"),
    "accents": klipper[:3] + (accents,),
    "missing": a1[:2] + ("Not There",) + a1[3:],
    "orphan": klipper[:2] + ("Orphan",) + klipper[3:],
    "pair": p1s[:2] + (klipper[2],) + p1s[3:],
}
text = '[backend]\nkind = "simulated"\nslice = true\n[slicer]\nkind = "orcaslicer"\n'
text += f"path = {json.dumps(str(pathlib.Path('orca').resolve()))}\ndatadir = {json.dumps(str(pathlib.Path('presets').resolve()))}\ntimeout_seconds = 280\n"
for name, (model, *names) in printers.items():
    text += f'[[printers]]\nid = "{name}"\nname = "{name}"\nmodel = "{model}"\n'
    text += "".join(f"{key}_profile = {json.dumps(value, ensure_ascii=False)}\n" for key, value in zip(("printer", "print", "filament"), names))
pathlib.Path("config.toml").write_text(text)
pathlib.Path("config.toml").chmod(0o600)

def complete(vendors, category, name):
    """One preset with everything it inherits."""
    found = {}
    for vendor in vendors:
        for path in pathlib.Path("presets/system", vendor, category).rglob("*.json"):
            preset = json.loads(path.read_bytes())
            found.setdefault(preset.get("name"), preset)
    chain = []
    while name:
        chain.append(found[name])
        name = found[name].get("inherits")
    result = {}
    for preset in reversed(chain):
        result.update(preset)
    result.pop("inherits", None)
    return result

for name, vendors, names in (("a1", ["BBL"], a1), ("p1s", ["BBL", "OrcaFilamentLibrary"], p1s), ("klipper", ["Custom", "OrcaFilamentLibrary"], klipper)):
    for category, preset in zip(("machine", "process", "filament"), names[1:]):
        preset = complete(vendors, category, preset)
        if name == "a1" and category == "machine":
            preset["before_layer_change_gcode"] = "G92 E0"
        pathlib.Path(f"{name}-{category}.json").write_text(json.dumps(preset))
PY
python3 shapes.py

failed=0
report() { # name, what must be in the text, text
    if [[ $3 =~ $2 ]]; then printf 'pass  %s\n' "$1"; else
        printf 'FAIL  %s\n      expected: %s\n      got: %s\n' "$1" "$2" "${3:0:900}"
        failed=1
    fi
}
prepare() { # printer, file, what must be in the report
    local text
    text=$(timeout 300 "$program" check "$1" --prepare "$2" --json 2>/dev/null) || true
    report "$1 $2" "$3" "$text"
}
direct() { # presets, output folder, model, more slicer arguments
    local presets=$1 out=$work/$2 model=$3
    shift 3
    mkdir -p "$out"
    (cd "$out" && timeout 300 "$work/orca" --load-filaments="$work/$presets-filament.json" \
        --load-settings="$work/$presets-machine.json;$work/$presets-process.json" \
        --export-3mf=sliced.3mf --outputdir="$out" "$@" "$model" >log.txt 2>&1) ||
        { echo "FAIL  direct run in $out: see log.txt"; failed=1; }
}

echo "Working in $work"
text=$("$program" profiles)
report "profiles lists the A1 preset" 'Bambu Lab A1 0\.4 nozzle  \(built-in\)  \[used by a1' "$text"
if [[ $text == *$'\n    Bambu Lab A1  ('* ]]; then
    echo "FAIL  profiles lists a printer model that is no preset"
    failed=1
fi

if [[ $part == slice || $part == all ]]; then
    for printer in a1 p1s klipper; do
        prepare "$printer" cube.3mf '"seconds":[1-9].*"filament_mm":[1-9].*"layers":30'
        prepare "$printer" plate.stl '"seconds":[1-9].*"layers":10'
    done
    prepare a1 two.3mf '"layers":30'
    prepare own cube.3mf '"layers":30'
    prepare mk4s cube.3mf '"layers":30'
    prepare accents cylinder.stl '"layers":30'
fi
if [[ $part == plates || $part == all ]]; then
    # Parts too large to share a bed give a project with three plates.
    direct p1s project "$work/large.3mf" --arrange=1
    prepare p1s project/sliced.3mf '"layers":5,.*3 plates with parts; only plate 1.*newer version'
    python3 - <<'PY'
"""Adds a last plate without a part to the project."""
import zipfile
with zipfile.ZipFile("project/sliced.3mf") as old, zipfile.ZipFile("empty.3mf", "w", zipfile.ZIP_DEFLATED) as new:
    for name in old.namelist():
        text = old.read(name)
        if name == "Metadata/model_settings.config":
            number = text.count(b"<plate>") + 1
            start, end = text.rsplit(b"</plate>", 1)
            text = start + f'</plate><plate><metadata key="plater_id" value="{number}"/></plate>'.encode() + end
        new.writestr(name, text)
PY
    prepare p1s empty.3mf '"layers":5,.*3 plates with parts; only plate 1'
    direct p1s three "$work/project/sliced.3mf" --slice=0 --allow-newer-file=1
    direct p1s second "$work/project/sliced.3mf" --slice=2 --allow-newer-file=1
    direct a1 a1 "$work/cube.3mf" --slice=0
    direct klipper klipper "$work/cube.3mf" --slice=0
    cp a1/sliced.3mf files/a1.gcode.3mf
    cp three/sliced.3mf files/three.gcode.3mf
    cp second/sliced.3mf files/second.gcode.3mf
    cp klipper/plate_1.gcode files/klipper.gcode
    prepare klipper files/klipper.gcode '"layers":30.*names the printer model .*which matches'
    echo "To start these files on the mock printers, run the ignored real_orcaslicer tests of"
    echo "tests/bambu.rs and tests/moonraker.rs with DUTCHMAN_PRINT_REAL_ORCA_FILES=$work/files"
fi
if [[ $part == refusals || $part == all ]]; then
    prepare a1 huge.stl 'No part fits completely'
    prepare pair cube.3mf 'print profile is not made for this printer profile'
    prepare missing cube.3mf 'Not There.* was not found'
    prepare orphan cube.3mf 'Gone.* was not found\. Profile .*Orphan'
fi
exit "$failed"
