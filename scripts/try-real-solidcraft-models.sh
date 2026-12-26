#!/usr/bin/env bash
# Makes models with an installed SolidCraft, slices them through Print with the real OrcaSlicer
# and PrusaSlicer, and measures the G-code. No printer and no network.
#
# Usage: scripts/try-real-solidcraft-models.sh <dutchman-print program> [orcaslicer|prusaslicer|all] [model ...]
#
# Models: plate tall bodies stack assembly together inches far below above names. Without names,
# all of them; each is exported as 3MF and STL. Set SOLIDCRAFT to solidcraft-cli when it is not on
# the PATH. Uses the slicers' Flatpaks. For another installation set ORCA or PRUSA to its program
# and ORCA_PROFILES or PRUSA_PROFILES to its folder of built-in presets (…/resources/profiles).
#
# Your own designs, presets, settings and printers are never read: everything happens in a new
# folder under your home folder, which is kept for inspection. One slicer runs at a time.
#
# Results: "pass" is as designed; "told" is different, and Print's estimate says why; "refused"
# was not sliced; "FAIL" is a wrong size, a lost part, or a part in the air without a word.
set -euo pipefail

program=${1:-}
slicers=${2:-all}
if [[ ! -x $program || ! $slicers =~ ^(orcaslicer|prusaslicer|all)$ ]]; then
    echo "Usage: scripts/try-real-solidcraft-models.sh <dutchman-print program> [orcaslicer|prusaslicer|all] [model ...]" >&2
    exit 2
fi
shift $(($# < 2 ? $# : 2))
[[ $slicers != all ]] || slicers=orcaslicer,prusaslicer
program=$(realpath "$program")
here=$(dirname "$(realpath "$0")")
solidcraft=$(command -v "${SOLIDCRAFT:-solidcraft-cli}") || { echo "Install SolidCraft, or set SOLIDCRAFT to solidcraft-cli." >&2; exit 2; }
command -v python3 >/dev/null || { echo "Install python3 first." >&2; exit 2; }
for model in "$@"; do
    [[ " plate tall bodies stack assembly together inches far below above names " == *" $model "* ]] ||
        { echo "Unknown model $model. The list is at the top of this script." >&2; exit 2; }
done

work=$(mktemp -d "$HOME/print-solidcraft-try.XXXXXX")
mkdir -p "$work"/{home,data,tmp,orca/system,orca/user,prusa/vendor}

# Writes a launcher that keeps what the slicer made in the folder named in the file "capture".
launcher() { # name, command
    printf '#!/bin/sh\n%s "$@"\ncode=$?\nfor file in sliced.gcode sliced.3mf; do\n    if [ -f "$file" ]; then cp "$file" "$(cat "%s/capture")/"; fi\ndone\nexit $code\n' "$2" "$work" >"$work/$1"
    chmod 700 "$work/$1"
}
flatpak_id() {
    local name
    for name in "$@"; do
        if flatpak info "$name" >/dev/null 2>&1; then echo "$name"; return; fi
    done
    echo "None of these Flatpaks is installed: $*. Set ORCA or PRUSA for another installation." >&2
    return 1
}
flatpak_run() { # id, program
    echo "flatpak run --unshare=network --nodevice=all --filesystem='$work' --command=$2 $1"
}

"$program" --version
"$solidcraft" --version
if [[ $slicers == *orcaslicer* ]]; then
    if [[ -n ${ORCA:-} ]]; then
        profiles=${ORCA_PROFILES:?Set ORCA_PROFILES to the folder with the built-in presets.}
        launcher orcaslicer "'$(realpath "$ORCA")'"
    else
        id=$(flatpak_id io.github.softfever.OrcaSlicer com.orcaslicer.OrcaSlicer)
        profiles=$(flatpak info --show-location "$id")/files/share/OrcaSlicer/profiles
        launcher orcaslicer "$(flatpak_run "$id" orca-slicer)"
        flatpak info "$id" | grep -E '^ *(ID|Version):'
    fi
    for vendor in BBL OrcaFilamentLibrary; do
        cp -r "$profiles/$vendor" "$work/orca/system/"
    done
fi
if [[ $slicers == *prusaslicer* ]]; then
    if [[ -n ${PRUSA:-} ]]; then
        profiles=${PRUSA_PROFILES:?Set PRUSA_PROFILES to the folder with the built-in presets.}
        launcher prusaslicer "'$(realpath "$PRUSA")'"
    else
        id=$(flatpak_id com.prusa3d.PrusaSlicer)
        profiles=$(flatpak info --show-location "$id")/files/share/PrusaSlicer/profiles
        launcher prusaslicer "$(flatpak_run "$id" prusa-slicer)"
        flatpak info "$id" | grep -E '^ *(ID|Version):'
    fi
    cp "$profiles/PrusaResearch.ini" "$work/prusa/vendor/"
    # Registers the printer and the filament, as PrusaSlicer's own setup does.
    printf 'no_defaults = 1\n[vendor:PrusaResearch]\nmodel:MINI = 0.4\n[filaments]\nPrusament PLA = 1\n' >"$work/prusa/PrusaSlicer.ini"
fi

printer() { # slicer, its presets folder, model, printer preset, print preset, filament preset
    [[ $slicers == *$1* ]] || return 0
    cat >>"$work/config.toml" <<TOML

[slicers.$1]
kind = "$1"
path = "$work/$1"
datadir = "$work/$2"
timeout_seconds = 240

[[printers]]
id = "$1"
name = "$1"
model = "$3"
slicer = "$1"
printer_profile = "$4"
print_profile = "$5"
filament_profile = "$6"
TOML
}
printf '[backend]\nkind = "simulated"\nslice = true\n' >"$work/config.toml"
printer orcaslicer orca "Bambu Lab A1" "Bambu Lab A1 0.4 nozzle" "0.20mm Standard @BBL A1" "Generic PLA @BBL A1"
printer prusaslicer prusa MINI "Original Prusa MINI & MINI+" "0.20mm QUALITY @MINI" "Prusament PLA"
chmod 600 "$work/config.toml"

export HOME=$work/home TMPDIR=$work/tmp DUTCHMAN_PRINT_DATA=$work/data
export DUTCHMAN_PRINT_CONFIG=$work/config.toml
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME DISPLAY WAYLAND_DISPLAY
cd "$work"
echo "Working in $work"
exec python3 "$here/try_real_solidcraft_models.py" "$program" "$solidcraft" "$slicers" "$@"
