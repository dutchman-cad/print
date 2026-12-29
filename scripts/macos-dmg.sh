#!/usr/bin/env bash
# Build a universal, ad hoc signed Dutchman Print app and a headless drag-to-install image.
# Usage: scripts/macos-dmg.sh <version> <aarch64-dir> <x86_64-dir> <out.dmg>
# Each input directory holds both programs and their two generated notices files.
set -euo pipefail
export PYTHONDONTWRITEBYTECODE=1

if [[ $# -ne 4 ]]; then
  echo 'Usage: scripts/macos-dmg.sh <version> <aarch64-dir> <x86_64-dir> <out.dmg>' >&2
  exit 2
fi
version=$1 arm=$2 intel=$3 out=$4
root=$(cd "$(dirname "$0")/.." && pwd)
settings="$root/scripts/dmg-settings.py"
python3 "$settings" check-inputs "$version" "$arm" "$intel" "$out" "$root"
if [[ $(uname -s) != Darwin ]]; then
  echo 'Building a disk image requires macOS. Run this script on a Mac with the release inputs.' >&2
  exit 1
fi
for tool in lipo codesign plutil hdiutil sips tiffutil; do
  if ! command -v "$tool" >/dev/null; then
    echo "Missing packaging tool: $tool. Install the macOS command line tools and try again." >&2
    exit 1
  fi
done

# All build scratch, including pip's downloads and the private venv, stays in the checkout.
mkdir -p "$root/.lane"
work=$(mktemp -d "$root/.lane/macos-dmg.XXXXXXXX")
export TMPDIR="$work"
mount="$work/mounted"
attached=false
detach_volume() {
  local attempt
  for attempt in 1 2 3; do
    if hdiutil detach "$mount"; then
      attached=false
      return 0
    fi
    echo "Disk image is busy; trying to detach it again (attempt $attempt of 3)." >&2
    sleep 2
  done
  if hdiutil detach -force "$mount"; then
    attached=false
  else
    echo "Could not detach $mount. Eject it in Disk Utility before removing the packaging scratch." >&2
    return 1
  fi
}
cleanup() {
  if [[ $attached == true ]]; then
    detach_volume || true
  fi
  # Retain scratch for diagnosis; no other worktree or system temporary folder is touched.
  echo "Packaging scratch: $work" >&2
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

app="$work/Dutchman Print.app"
python3 "$settings" prepare "$version" "$arm" "$intel" "$app" "$root"
plutil -lint "$app/Contents/Info.plist"
lipo -create "$arm/dutchman-print-app" "$intel/dutchman-print-app" \
  -output "$app/Contents/MacOS/DutchmanPrint"
lipo -create "$arm/dutchman-print" "$intel/dutchman-print" \
  -output "$app/Contents/Helpers/dutchman-print"
for program in "$app/Contents/MacOS/DutchmanPrint" "$app/Contents/Helpers/dutchman-print"; do
  chmod 755 "$program"
  lipo "$program" -verify_arch arm64 x86_64
done

# Seal the helper before the bundle; never use recursive signing to hide missing steps.
codesign --force --sign - --timestamp=none "$app/Contents/Helpers/dutchman-print"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app/Contents/Helpers/dutchman-print"
codesign --verify --strict --verbose=2 "$app"
check_version() {
  local actual
  actual=$("$1" --version)
  if [[ $actual != "$2 $version" ]]; then
    echo "Packaged $2 did not report version $version. Rebuild both release inputs and try again." >&2
    exit 1
  fi
}
check_version "$app/Contents/MacOS/DutchmanPrint" dutchman-print-app
check_version "$app/Contents/Helpers/dutchman-print" dutchman-print

sips -s format tiff -s dpiWidth 72 -s dpiHeight 72 \
  "$root/assets/dmg/background.png" --out "$work/background.tiff"
sips -s format tiff -s dpiWidth 144 -s dpiHeight 144 \
  "$root/assets/dmg/background@2x.png" --out "$work/background@2x.tiff"
tiffutil -cathidpicheck "$work/background.tiff" "$work/background@2x.tiff" \
  -out "$work/installer-background.tiff"
python3 -m venv "$work/venv"
"$work/venv/bin/python3" -m pip --disable-pip-version-check install \
  --require-hashes --only-binary :all: --no-cache-dir -r "$root/scripts/dmg-requirements.txt"
"$work/venv/bin/dmgbuild" -s "$settings" \
  -D "app=$app" -D "background=$work/installer-background.tiff" \
  -D "icon=$root/assets/icon/DutchmanPrint.icns" -D "version=$version" \
  "Dutchman Print $version" "$out"

hdiutil verify "$out"
mkdir -p "$mount"
# Set the flag first so a partial attach is also detached on failure.
attached=true
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mount" "$out"
python3 "$settings" check-mounted "$mount" "$app" "$work/installer-background.tiff"
codesign --verify --strict --verbose=2 "$mount/Dutchman Print.app/Contents/Helpers/dutchman-print"
codesign --verify --strict --verbose=2 "$mount/Dutchman Print.app"
detach_volume
python3 "$settings" checksum "$out"
echo "Built and verified $out and $out.sha256."
