#!/usr/bin/env bash
# Tries Print with the PrusaSlicer that is installed here. Uses invented shapes, a data folder of
# its own, simulated printers and a mock PrusaLink on 127.0.0.1. It never touches your presets.
#
# Usage: scripts/try-real-prusaslicer.sh <dutchman-print program> [PrusaSlicer program]
#
# Without a second argument it uses the Flatpak, with its network off. PRUSA_BUNDLE names the
# PrusaResearch.ini that came with another PrusaSlicer. Slices one model at a time, about eight in
# all, so allow a few minutes. The files stay in target/try-real-prusaslicer.*
set -uo pipefail
cd "$(dirname "$0")/.."
print=$(realpath -e -- "${1:?Usage: scripts/try-real-prusaslicer.sh <dutchman-print program> [PrusaSlicer program]}") || exit 2
mkdir -p target
dir=$(mktemp -d "$PWD/target/try-real-prusaslicer.XXXXXX")
mkdir -p "$dir/data/vendor" "$dir/bin"

if [[ -n ${2:-} ]]; then
    slicer=$(realpath -e -- "$2") || exit 2
    bundle=${PRUSA_BUNDLE:?Set PRUSA_BUNDLE to the PrusaResearch.ini that came with this PrusaSlicer.}
    direct=("$slicer")
else
    id=com.prusa3d.PrusaSlicer
    slicer=
    for root in /var/lib/flatpak "$HOME/.local/share/flatpak"; do
        if [[ -z $slicer && -x $root/exports/bin/$id ]]; then
            slicer=$root/exports/bin/$id
            bundle=${PRUSA_BUNDLE:-$root/app/$id/current/active/files/share/PrusaSlicer/profiles/PrusaResearch.ini}
        fi
    done
    [[ -n $slicer ]] || { echo "No Flatpak of PrusaSlicer. Name its program as the second argument." >&2; exit 2; }
    # Print finds this first on PATH and starts the slicer through it, so that stays offline too.
    real=$(command -v flatpak)
    printf '#!/bin/sh\nshift\nexec nice -n 10 "%s" run --unshare=network --nodevice=all "$@"\n' "$real" >"$dir/bin/flatpak"
    chmod 700 "$dir/bin/flatpak"
    export PATH="$dir/bin:$PATH"
    direct=(flatpak run --command=prusa-slicer "--filesystem=$dir" "$id")
fi
cp -- "$bundle" "$dir/data/vendor/PrusaResearch.ini" || exit 2
cat >"$dir/data/PrusaSlicer.ini" <<'INI'
version = 2.9.8
no_defaults = 1
[vendor:PrusaResearch]
model:MINI = 0.4
model:MK4S = 0.4
[filaments]
Generic PLA = 1
INI

python3 -I - "$dir" <<'PY' || exit 2
import pathlib, struct, sys, zipfile
out = pathlib.Path(sys.argv[1])
def box(w, d, h):
    v = [(a * w, b * d, c * h) for c in (0, 1) for a, b in ((0, 0), (1, 0), (1, 1), (0, 1))]
    return v, [(0,2,1),(0,3,2),(4,5,6),(4,6,7),(0,1,5),(0,5,4),(1,2,6),(1,6,5),(2,3,7),(2,7,6),(3,0,4),(3,4,7)]
def stl(name, mesh):
    v, t = mesh
    faces = b"".join(struct.pack("<3f", 0, 0, 0) + b"".join(struct.pack("<3f", *v[i]) for i in f) + b"\0\0" for f in t)
    (out / name).write_bytes(b"invented shape".ljust(80) + struct.pack("<I", len(t)) + faces)
TYPES = '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>'
RELS = '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="r" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'
def project(name, model):
    with zipfile.ZipFile(out / name, "w", zipfile.ZIP_DEFLATED) as z:
        for path, text in (("[Content_Types].xml", TYPES), ("_rels/.rels", RELS), ("3D/3dmodel.model", model)):
            z.writestr(path, text)
def model(mesh, places):
    v, t = mesh
    vertices = "".join(f'<vertex x="{a}" y="{b}" z="{c}"/>' for a, b, c in v)
    triangles = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in t)
    items = "".join(f'<item objectid="1" transform="1 0 0 0 1 0 0 0 1 {x} {y} 0"/>' for x, y in places)
    return f'<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh></object></resources><build>{items}</build></model>'
stl("Würfel (1).stl", box(20, 20, 3))
project("two.3mf", model(box(15, 15, 3), [(20, 20), (60, 60)]))
project("huge.3mf", model(box(500, 500, 3), [(0, 0)]))
project("broken.3mf", "<model><resources><object")
PY

# A PrusaLink that takes one file and one Start, and keeps what it was sent.
python3 -I - "$dir" <<'PY' &
import http.server, json, pathlib, sys
out = pathlib.Path(sys.argv[1])
state = {"state": "IDLE", "name": "", "size": 0, "id": 1}
class Mock(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def reply(self, code, value=None):
        body = b"" if value is None else json.dumps(value).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        file = {"name": state["name"], "size": state["size"], "type": "PRINT_FILE"}
        status = {"printer": {"state": state["state"], "temp_nozzle": 25.0, "temp_bed": 25.0}}
        if state["state"] != "IDLE":
            status["job"] = {"id": state["id"], "progress": 1, "time_remaining": 120}
        found = {
            "/api/v1/status": status,
            "/api/v1/job": {"id": state["id"], "state": state["state"], "file": {"name": state["name"]}},
            "/api/v1/info": {"serial": "invented-1", "nozzle_diameter": 0.4, "mmu": False},
            "/api/version": {"firmware": "invented"},
            "/api/v1/storage": {"storage_list": [{"path": "/usb", "available": True, "read_only": False, "free_space": 10**9}]},
        }.get(self.path, file if self.path.startswith("/api/v1/files/") else None)
        self.reply(200 if found else 404, found)
    def do_PUT(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        state.update(name=self.path.rsplit("/", 1)[-1], size=len(data))
        (out / "received.gcode").write_bytes(data)
        self.reply(201)
    def do_POST(self):
        state["state"] = "PRINTING"
        (out / "started").write_text("started")
        self.reply(204)
    def log_message(self, *_):
        pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Mock)
(out / "port.new").write_text(str(server.server_port))
(out / "port.new").rename(out / "port")
server.serve_forever()
PY
mock=$!
trap 'kill "$mock" 2>/dev/null' EXIT
for _ in {1..50}; do [[ -s $dir/port ]] && break; sleep 0.1; done
[[ -s $dir/port ]] || { echo "The mock printer did not start." >&2; exit 2; }

config() { # name, backend lines, extra printer lines
    cat >"$dir/$1.toml" <<TOML
[backend]
$2
[slicer]
kind = "prusaslicer"
path = "$slicer"
datadir = "$dir/data"
timeout_seconds = 300
[[printers]]
id = "mini"
name = "MINI"
model = "MINI"
printer_profile = "Original Prusa MINI & MINI+"
print_profile = "0.20mm QUALITY @MINI"
filament_profile = "Generic PLA"
$3
TOML
    chmod 600 "$dir/$1.toml"
}
config simulated $'kind = "simulated"\nslice = true' '[[printers]]
id = "mk4s"
name = "MK4S"
model = "MK4S"
printer_profile = "Original Prusa MK4S 0.4 nozzle"
print_profile = "0.20mm SPEED @MK4S 0.4"
filament_profile = "Prusament PLA @MK4S"'
config mock 'kind = "printers"' "kind = \"prusalink\"
url = \"http://127.0.0.1:$(<"$dir/port")\"
api_key = \"key-of-the-mock\""

failures=0
result() { # name, whether it went as expected, details
    if [[ $2 == 0 ]]; then echo "ok    $1"; else echo "FAIL  $1"; failures=$((failures + 1)); fi
    [[ -z ${3:-} ]] || echo "      $3"
}
# Print gives up on a save after 3 seconds. A very busy disk is not what is tried here, so that
# is tried again, in a new data folder.
run() {
    local out attempt
    for attempt in 1 2 3 4 5; do
        out=$("$print" --config "$dir/$config.toml" --data-dir "$dir/jobs-$config-$((++runs))-$BASHPID" "$@" </dev/null 2>&1)
        [[ $out == *"Cannot save "* && ! -e $dir/started ]] || break
        echo "      The disk is too slow to save the job; trying again ($attempt)." >&2
    done
    printf '%s\n' "$out"
}
runs=0
config=simulated
estimate='import json,sys
e=json.loads(sys.stdin.readline())["estimate"]
assert e["seconds"]>0 and e["filament_mm"]>0 and e["filament_g"]>0
print(e["seconds"], "s,", e["filament_mm"], "mm,", e["filament_g"], "g")'
prepares() { # name, file, printer
    local out details
    out=$(run print "$2" --printer "$3" --json)
    details=$(python3 -I -c "$estimate" <<<"$out" 2>/dev/null)
    result "$1" $? "${details:-${out:0:600}}"
}
refuses() { # name, expected words, print arguments
    local out name=$1 words=$2
    shift 2
    out=$(run print "$@")
    [[ $out == *"$words"* ]]
    result "$name" $? "$(grep -v '^$' <<<"$out" | head -1 | cut -c1-300)"
}

out=$(run profiles --json)
[[ $out == *'"Original Prusa MINI & MINI+"'* && $out == *'"not_found":[]'* ]]
result "profiles lists the configured names" $?
prepares "an STL is sliced for a MINI" "$dir/Würfel (1).stl" mini
prepares "a 3MF with two parts is sliced for an MK4S" "$dir/two.3mf" mk4s

presets=("--datadir=$dir/data" "--printer-profile=Original Prusa MINI & MINI+" "--print-profile=0.20mm QUALITY @MINI" "--material-profile=Generic PLA")
timeout 300 "${direct[@]}" --export-gcode --no-binary-gcode "--output=$dir/cube.gcode" "${presets[@]}" "$dir/Würfel (1).stl" >"$dir/slicer.log" 2>&1
timeout 300 "${direct[@]}" --export-gcode "--output=$dir/cube.bgcode" "${presets[@]}" "$dir/Würfel (1).stl" >>"$dir/slicer.log" 2>&1
prepares "text G-code named after a file with an accent" "$dir/cube.gcode" mini
prepares "the same as binary G-code" "$dir/cube.bgcode" mini

refuses "a model larger than the bed" "does not fit on the bed" "$dir/huge.3mf" --printer mini
refuses "a preset that is not installed" "dutchman-print profiles" "$dir/two.3mf" --printer mini --filament-profile "No such filament"
refuses "a 3MF with a damaged model" "cannot read the model" "$dir/broken.3mf" --printer mini

config=mock
out=$(run print "$dir/two.3mf" --printer mini --bed-clear --yes)
[[ -e $dir/started ]] && grep -q '^; printer_model = MINI' "$dir/received.gcode"
result "a sliced job is uploaded to and started on a mock PrusaLink" $? "$(tail -1 <<<"$out" | cut -c1-300)"

echo "Files: $dir"
((failures == 0))
