#!/usr/bin/env python3
"""Write the Homebrew formula and cask, winget, Scoop, and Arch packages for a published release.

Only files are written: nothing is downloaded or published. The packages install the release
archives and installers named by scripts/package-release.py. See "Package managers" in docs/print.md.
"""

import argparse
import importlib.util
import json
from pathlib import Path
import re

spec = importlib.util.spec_from_file_location(
    "package_release", Path(__file__).resolve().with_name("package-release.py"))
packaging = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packaging)

REPOSITORY = "https://github.com/dutchman-cad/print"
DESCRIPTION = "Local 3D printer companion for SolidCraft and the command line"
WINGET_ID = "DutchmanCAD.DutchmanPrint"
WINGET_SCHEMA = "1.6.0"
# The uninstall entry of packaging/windows/dutchman-print.iss.
WINDOWS_PRODUCT = "{1D680DAF-839B-4942-A8AC-7A7A13FEA594}_is1"
WINDOWS = "x86_64-pc-windows-msvc"
# License texts that Homebrew and Arch install beside the program.
LICENSES = ("LICENSE", "NOTICE", packaging.NOTICES, packaging.RUST_NOTICES)


def stable_archives(version: str) -> dict[str, str]:
    """The archive of each target and each installer; a release candidate has no packages."""
    archives = {target: packaging.names(target, version)[2] for target in packaging.TARGETS}
    archives |= {name: name for name in packaging.installers(version)}
    if "-" in version:
        raise ValueError(f"{version} is a release candidate. Package managers only get a final "
                         "X.Y.Z release: run this again after publishing one.")
    return archives


def read_checksums(source: Path, version: str) -> dict[str, str]:
    """The SHA-256 of each target's archive and each installer, from one file or a folder of .sha256 files."""
    archives = stable_archives(version)
    files = sorted(source.glob("*.sha256")) if source.is_dir() else [source]
    found: dict[str, str] = {}
    for file in files:
        for line in file.read_text(encoding="utf-8").splitlines():
            match = re.fullmatch(r"([0-9a-f]{64})  (\S+)", line)
            if not match:
                raise ValueError(f"{file}: expected lines with a SHA-256, two spaces, and a file name.")
            if match[2] in found:
                raise ValueError(f"{file}: {match[2]} has more than one checksum.")
            found[match[2]] = match[1]
    expected = set(archives.values())
    if set(found) != expected:
        raise ValueError(f"{source}: missing checksums for {sorted(expected - set(found))} "
                         f"and unexpected ones for {sorted(set(found) - expected)}. "
                         f"Use the .sha256 files of release v{version}.")
    return {target: found[archive] for target, archive in archives.items()}


def download(target: str, version: str) -> str:
    """The address of a target's archive, or of an installer by its file name."""
    name = packaging.names(target, version)[2] if target in packaging.TARGETS else target
    return f"{REPOSITORY}/releases/download/v{version}/{name}"


def installer(kind: str, version: str) -> str:
    return next(name for name, found in packaging.installers(version).items() if found == kind)


def background_notes(version: str, command: str) -> list[str]:
    """What a package says after installing: Print runs in the background only on request."""
    return [
        "Print does not run in the background unless you set that up.",
        "First add a printer, as the guide explains:",
        f"  {REPOSITORY}/blob/v{version}/docs/print.md",
        "To start Print each time you sign in, write a service file:",
        f"  {command}",
        "Then run the commands it shows.",
    ]


def homebrew(version: str, sums: dict[str, str]) -> dict[str, str]:
    def source(target: str) -> str:
        return f'url "{download(target, version)}"\n      sha256 "{sums[target]}"'

    licenses = ", ".join(f'"{name}"' for name in LICENSES)
    # The service names the opt path, which stays the same after `brew upgrade`.
    return {"homebrew/Formula/dutchman-print.rb": f'''\
class DutchmanPrint < Formula
  desc "{DESCRIPTION}"
  homepage "{REPOSITORY}"
  version "{version}"
  license "Apache-2.0"

  on_macos do
    on_arm do
      {source("aarch64-apple-darwin")}
    end
    on_intel do
      {source("x86_64-apple-darwin")}
    end
  end

  on_linux do
    on_arm do
      {source("aarch64-unknown-linux-gnu")}
    end
    on_intel do
      {source("x86_64-unknown-linux-gnu")}
    end
  end

  def install
    bin.install "dutchman-print"
    prefix.install {licenses}
  end

  def caveats
    <<~EOS
      Print does not run in the background unless you start it there.
      First add a printer, as the guide explains:
        {REPOSITORY}/blob/v#{{version}}/docs/print.md
      The background service reads the config in its default place and keeps its data in:
        #{{var}}/dutchman-print
    EOS
  end

  # Runs only after `brew services start dutchman-print`.
  service do
    run [opt_bin/"dutchman-print", "--data-dir", var/"dutchman-print", "serve"]
    keep_alive successful_exit: false
    log_path var/"log/dutchman-print.log"
    error_log_path var/"log/dutchman-print.log"
  end

  test do
    assert_equal "dutchman-print #{{version}}", shell_output("#{{bin}}/dutchman-print --version").strip
  end
end
'''}


def cask(version: str, sums: dict[str, str]) -> dict[str, str]:
    image = installer("disk image", version)
    # The name differs from the formula's: a cask and a formula cannot share one.
    return {"homebrew/Casks/dutchman-print-app.rb": f'''\
cask "dutchman-print-app" do
  version "{version}"
  sha256 "{sums[image]}"

  url "{download(image, version)}"
  name "Dutchman Print"
  desc "{DESCRIPTION}"
  homepage "{REPOSITORY}"

  app "Dutchman Print.app"

  uninstall_preflight do
    system_command "#{{appdir}}/Dutchman Print.app/Contents/MacOS/DutchmanPrint",
                   args: ["--quit"], must_succeed: false
  end

  caveats <<~EOS
    The first time, macOS asks before it opens Dutchman Print. The guide shows the steps:
      {REPOSITORY}/blob/v{version}/docs/print.md
  EOS
end
'''}


def winget(version: str, sums: dict[str, str]) -> dict[str, str]:
    setup = installer("Windows program", version)
    publisher, package = WINGET_ID.split(".")
    base = f"winget/manifests/{publisher[0].lower()}/{publisher}/{package}/{version}/{WINGET_ID}"

    def manifest(kind: str, body: str) -> str:
        return (f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{kind}."
                f"{WINGET_SCHEMA}.schema.json\n"
                f"PackageIdentifier: {WINGET_ID}\nPackageVersion: {version}\n{body}"
                f"ManifestType: {kind}\nManifestVersion: {WINGET_SCHEMA}\n")

    # The checksum is quoted because YAML can read some hexadecimal text as a number.
    return {
        f"{base}.yaml": manifest("version", "DefaultLocale: en-US\n"),
        f"{base}.installer.yaml": manifest("installer", f"""\
InstallerType: inno
Scope: user
UpgradeBehavior: install
Commands:
- dutchman-print
ExpectedReturnCodes:
- InstallerReturnCode: 7
  ReturnResponse: packageInUse
ProductCode: "{WINDOWS_PRODUCT}"
Installers:
- Architecture: x64
  InstallerUrl: {download(setup, version)}
  InstallerSha256: "{sums[setup].upper()}"
"""),
        f"{base}.locale.en-US.yaml": manifest("defaultLocale", f"""\
PackageLocale: en-US
Publisher: Dutchman CAD
PublisherUrl: https://github.com/dutchman-cad
PackageName: Dutchman Print
PackageUrl: {REPOSITORY}
License: Apache-2.0
LicenseUrl: {REPOSITORY}/blob/v{version}/LICENSE
ShortDescription: {DESCRIPTION}
Moniker: dutchman-print
ReleaseNotesUrl: {REPOSITORY}/releases/tag/v{version}
InstallationNotes: Open Dutchman Print from the Start menu. It runs until you quit it.
"""),
    }


def scoop(version: str, sums: dict[str, str]) -> dict[str, str]:
    folder, binary, _ = packaging.names(WINDOWS, version)
    manifest = {
        "version": version,
        "description": DESCRIPTION,
        "homepage": REPOSITORY,
        "license": "Apache-2.0",
        "notes": background_notes(
            version, r'dutchman-print --data-dir "$HOME\print-data" service-file --output dutchman-print.xml')
        + ["Stop Print before updating it: Windows cannot replace a running program."],
        "architecture": {"64bit": {
            "url": download(WINDOWS, version), "hash": sums[WINDOWS], "extract_dir": folder}},
        "bin": binary,
        "shortcuts": [["dutchman-print-app.exe", "Dutchman Print"]],
    }
    return {"scoop/bucket/dutchman-print.json": json.dumps(manifest, indent=4) + "\n"}


def arch(version: str, sums: dict[str, str]) -> dict[str, str]:
    name = "dutchman-print-bin"
    machines = ("x86_64", "aarch64")
    depends = ("glibc", "gcc-libs", "ca-certificates")
    description = DESCRIPTION + " (prebuilt release)"
    linux = {machine: f"{machine}-unknown-linux-gnu" for machine in machines}
    sources = "\n".join(
        f'source_{machine}=("$url/releases/download/v$pkgver/dutchman-print-$pkgver-{target}.tar.gz")'
        for machine, target in linux.items())
    checksums = "\n".join(f"sha256sums_{machine}=('{sums[target]}')" for machine, target in linux.items())
    pkgbuild = f'''\
# Maintainer: the Dutchman project <https://github.com/dutchman-cad/print>
# Repackages the release archive; nothing is compiled. Written by scripts/package-managers.py.
pkgname={name}
pkgver={version}
pkgrel=1
pkgdesc='{description}'
arch=({" ".join(f"'{machine}'" for machine in machines)})
url='{REPOSITORY}'
license=('Apache-2.0')
depends=({" ".join(f"'{item}'" for item in depends)})
provides=('dutchman-print')
conflicts=('dutchman-print')
options=('!strip' '!debug')
install={name}.install
{sources}
{checksums}

check() {{
  local reported
  reported=$("$srcdir/dutchman-print-$pkgver-$CARCH-unknown-linux-gnu/dutchman-print" --version)
  if [[ "$reported" != "dutchman-print $pkgver" ]]; then
    echo "The program reports '$reported', not dutchman-print $pkgver." >&2
    return 1
  fi
}}

package() {{
  local dir="$srcdir/dutchman-print-$pkgver-$CARCH-unknown-linux-gnu"
  install -Dm755 "$dir/dutchman-print" "$pkgdir/usr/bin/dutchman-print"
  local file
  for file in {" ".join(LICENSES)}; do
    install -Dm644 "$dir/$file" "$pkgdir/usr/share/licenses/$pkgname/$file"
  done
  install -Dm644 "$dir/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"
}}
'''
    message = "\n".join(background_notes(
        version, "dutchman-print --data-dir ~/print-data service-file --output dutchman-print.service"))
    fields = [("pkgdesc", description), ("pkgver", version), ("pkgrel", "1"), ("url", REPOSITORY),
              ("install", f"{name}.install"), *(("arch", machine) for machine in machines),
              ("license", "Apache-2.0"), *(("depends", item) for item in depends),
              ("provides", "dutchman-print"), ("conflicts", "dutchman-print"),
              ("options", "!strip"), ("options", "!debug")]
    for machine, target in linux.items():
        fields += [(f"source_{machine}", download(target, version)), (f"sha256sums_{machine}", sums[target])]
    srcinfo = "".join(f"\t{key} = {value}\n" for key, value in fields)
    return {
        "arch/PKGBUILD": pkgbuild,
        f"arch/{name}.install": f"post_install() {{\n  cat <<'NOTES'\n{message}\nNOTES\n}}\n",
        "arch/.SRCINFO": f"pkgbase = {name}\n{srcinfo}\npkgname = {name}\n",
    }


def write(version: str, checksums: Path, output: Path) -> list[Path]:
    """Write every package, or nothing when the input is not one complete final release."""
    sums = read_checksums(checksums, version)
    files: dict[str, str] = {}
    for package in (homebrew, cask, winget, scoop, arch):
        files |= package(version, sums)
    if output.exists() and (not output.is_dir() or any(output.iterdir())):
        raise ValueError(f"{output} already exists and is not an empty folder. Choose a new one.")
    for name, text in files.items():
        path = output / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode())
    return [output / name for name in files]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="Final X.Y.Z version of the published release")
    parser.add_argument("checksums", type=Path,
                        help="Folder with the release's .sha256 files, or one file with all their lines")
    parser.add_argument("output", type=Path, help="New or empty folder for the packages")
    args = parser.parse_args()
    try:
        for path in write(args.version, args.checksums, args.output):
            print(path)
    except (OSError, ValueError) as error:
        parser.exit(1, f"Package managers: {error}\n")
