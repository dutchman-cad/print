#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
selection=${1:-}
seconds=${2:-}
targets=(prusalink duet repetier octoprint moonraker bambu ftps slicer config sacp snapmaker_http sdcp prusalink_digest sdcp_envelope duet_login queue safety history_pending history stop_receipt confirmations error_reply moonraker_monitor proxy server_headers confirmation upload_3mf upload_stl slicer_archive upload_bgcode)
if [[ ! $seconds =~ ^[1-9][0-9]*$ ]]; then
    echo "Usage: scripts/fuzz-run.sh <target|all> <seconds-per-target>" >&2
    exit 2
fi
if [[ $selection != all ]]; then
    found=false
    for target in "${targets[@]}"; do
        if [[ $target == "$selection" ]]; then found=true; fi
    done
    if [[ $found != true ]]; then echo "Unknown fuzz target: $selection" >&2; exit 2; fi
    targets=("$selection")
fi
mkdir -p fuzz/logs
cargo +nightly fuzz build
result=0
for target in "${targets[@]}"; do
    mkdir -p "fuzz/artifacts/$target"
    log="fuzz/logs/$target.log"
    status=0
    cargo +nightly fuzz run "$target" -- \
        "-max_total_time=$seconds" -rss_limit_mb=2048 -timeout=10 \
        "-artifact_prefix=$PWD/fuzz/artifacts/$target/" -print_final_stats=1 >"$log" 2>&1 || status=$?
    runs=$(awk '/stat::number_of_executed_units:/ {n=$2} END {print n+0}' "$log")
    crashes=$(find "fuzz/artifacts/$target" -maxdepth 1 -type f | wc -l)
    printf '%s runs=%s crashes=%s exit=%s\n' "$target" "$runs" "$crashes" "$status"
    if (( status != 0 )); then result=1; fi
done
exit "$result"
