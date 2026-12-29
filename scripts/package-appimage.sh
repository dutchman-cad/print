#!/usr/bin/env bash
# scripts/package-appimage.sh <target> <version> [binaries-dir]
# Build an AppImage, its zsync update file, and SHA-256 files for both.
# Needs curl, sha256sum, file, zsyncmake, squashfs-tools and timeout.
# APPIMAGE_TOOLS selects the pinned tool cache (default target/appimage-tools).
# Both target programs must run on this host, natively or through an emulator.
set -euo pipefail

fail() { echo "Packaging: $*" >&2; exit 1; }
if [[ $# -lt 2 || $# -gt 3 ]]; then
    echo 'Usage: scripts/package-appimage.sh <target> <version> [binaries-dir]' >&2
    exit 2
fi
target=$1 version=$2
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[1-9][0-9]*)?$ ]] || fail 'Use an X.Y.Z or X.Y.Z-rc.N version, with N from 1.'
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

APPIMAGETOOL_VERSION=1.9.1
RUNTIME_VERSION=20251108
case "$target" in
    x86_64-unknown-linux-gnu)
        arch=x86_64
        tool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
        runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
    aarch64-unknown-linux-gnu)
        arch=aarch64
        tool_sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
        runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
    *) fail "No AppImage target named $target. Use x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu." ;;
esac
bins=${3:-target/$target/release}
# Refuse an incomplete package before downloading tools or creating an output.
for input in "$bins/dutchman-print" "$bins/dutchman-print-app" \
    "$bins/THIRD-PARTY-NOTICES.txt" "$bins/RUST-LIBRARY-NOTICES.html" \
    LICENSE NOTICE packaging/linux/AppRun packaging/linux/dutchman-print.desktop \
    packaging/linux/io.github.dutchman_cad.dutchman_print.metainfo.xml \
    assets/icon/dutchman-print.svg assets/icon/dutchman-print-256.png; do
    [[ -f $input && -s $input ]] || fail "Missing or empty package input: $input"
done
for command in curl sha256sum file zsyncmake mksquashfs timeout; do
    command -v "$command" > /dev/null || fail "Install $command and run packaging again."
done

tools=$(mkdir -p "${APPIMAGE_TOOLS:-target/appimage-tools}" && cd "${APPIMAGE_TOOLS:-target/appimage-tools}" && pwd)
fetch() { # <url> <file> <sha256>; cached downloads are checked too.
    if [[ ! -f $tools/$2 ]]; then
        curl -fsSL --retry 3 --connect-timeout 20 --max-time 300 -o "$tools/$2.part" "$1"
        printf '%s  %s\n' "$3" "$tools/$2.part" | sha256sum --check --strict - >&2 || fail "The downloaded $2 has a different checksum."
        mv "$tools/$2.part" "$tools/$2"
    fi
    printf '%s  %s\n' "$3" "$tools/$2" | sha256sum --check --strict - >&2 || fail "The cached $2 has a different checksum. Remove it and run packaging again."
}
fetch "https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-$arch.AppImage" \
    "appimagetool-$APPIMAGETOOL_VERSION-$arch.AppImage" "$tool_sha"
fetch "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-$arch" \
    "runtime-$RUNTIME_VERSION-$arch" "$runtime_sha"
chmod +x "$tools/appimagetool-$APPIMAGETOOL_VERSION-$arch.AppImage"

# Keep staging and extract-and-run scratch in the checkout, including on shared hosts.
mkdir -p .lane dist
work=$(mktemp -d "$root/.lane/appimage-$arch.XXXXXXXX")
export TMPDIR="$work"
appdir="$work/DutchmanPrint.AppDir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" \
    "$appdir/usr/share/icons/hicolor/scalable/apps" "$appdir/usr/share/icons/hicolor/256x256/apps" \
    "$appdir/usr/share/metainfo" "$appdir/usr/share/doc/dutchman-print"
for program in dutchman-print dutchman-print-app; do
    install -m755 "$bins/$program" "$appdir/usr/bin/$program"
done
install -m755 packaging/linux/AppRun "$appdir/AppRun"
install -m644 packaging/linux/dutchman-print.desktop "$appdir/dutchman-print.desktop"
install -m644 packaging/linux/dutchman-print.desktop "$appdir/usr/share/applications/dutchman-print.desktop"
install -m644 packaging/linux/io.github.dutchman_cad.dutchman_print.metainfo.xml "$appdir/usr/share/metainfo/"
install -m644 assets/icon/dutchman-print.svg "$appdir/dutchman-print.svg"
install -m644 assets/icon/dutchman-print.svg "$appdir/usr/share/icons/hicolor/scalable/apps/dutchman-print.svg"
install -m644 assets/icon/dutchman-print-256.png "$appdir/usr/share/icons/hicolor/256x256/apps/dutchman-print.png"
ln -s dutchman-print.svg "$appdir/.DirIcon"
install -m644 LICENSE NOTICE "$bins/THIRD-PARTY-NOTICES.txt" "$bins/RUST-LIBRARY-NOTICES.html" \
    "$appdir/usr/share/doc/dutchman-print/"

name="dutchman-print-$version-$arch.AppImage"
update="gh-releases-zsync|dutchman-cad|print|latest|dutchman-print-*-$arch.AppImage.zsync"
# Build in an empty folder so an old zsync file can never pass the check below.
(cd "$work" && ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 \
    "$tools/appimagetool-$APPIMAGETOOL_VERSION-$arch.AppImage" --no-appstream \
    --runtime-file "$tools/runtime-$RUNTIME_VERSION-$arch" -u "$update" "$appdir" "$name" >&2)
[[ -s $work/$name && -s $work/$name.zsync ]] || fail 'appimagetool did not write both the AppImage and its zsync file.'
export APPIMAGE_EXTRACT_AND_RUN=1
for program in dutchman-print dutchman-print-app; do
    reported=$(timeout 60 "$work/$name" --run "$program" --version)
    echo "$reported" >&2
    [[ $reported == "$program $version" ]] || fail "The AppImage's $program reports a different version. Rebuild both programs for $version."
done
# Check the icon's default entry point as well as explicit selection of both programs.
reported=$(timeout 60 "$work/$name" --version)
[[ $reported == "dutchman-print-app $version" ]] || fail 'The AppImage does not start dutchman-print-app by default.'
mkdir -p "$work/links"
ln -s "$work/$name" "$work/links/dutchman-print"
reported=$(timeout 60 "$work/links/dutchman-print" --version)
[[ $reported == "dutchman-print $version" ]] || fail 'The dutchman-print link does not start the command line program.'
for file in "$name" "$name.zsync"; do
    (cd "$work" && sha256sum "$file" > "$file.sha256")
    mv "$work/$file" "$work/$file.sha256" dist/
done
printf '%s\n' "$name"
