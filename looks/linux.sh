#!/bin/bash
# The Debian package and the AppImage on a clean Ubuntu.
set -euo pipefail
mkdir -p shots; ls -la get
(cd get && for sum in *.sha256; do sha256sum -c "$sum"; done)
sudo apt-get update -q >/dev/null
sudo apt-get install -yq xvfb xauth desktop-file-utils appstream libfuse2t64 lintian >/dev/null
export DUTCHMAN_PRINT_DATA=$PWD/data-deb
health() { curl -fsS -m 2 http://127.0.0.1:8730/healthz; }
wait_up() { for i in $(seq 30); do health && { echo; return; }; sleep 1; done; echo "did not answer"; cat "$DUTCHMAN_PRINT_DATA"/dutchman-print/*.log || true; return 1; }
sudo apt-get install -yq "./$(ls get/*.deb)"
dpkg -L dutchman-print | tail -30
desktop-file-validate /usr/share/applications/*utchman*rint*.desktop && echo desktop entry ok
appstreamcli validate --no-net /usr/share/metainfo/*utchman*rint*.xml || true
lintian "$(ls get/*.deb)" || true
dutchman-print --version
xvfb-run -a dutchman-print-app & wait_up
dutchman-print-app --quit; echo "deb quit: $?"; wait
sudo apt-get remove -yq dutchman-print >/dev/null; ! command -v dutchman-print; ls "$DUTCHMAN_PRINT_DATA" && echo "data kept"
image=$(ls get/*.AppImage); chmod +x "$image"
export DUTCHMAN_PRINT_DATA=$PWD/data-appimage
"$image" --appimage-updateinformation
xvfb-run -a "$image" & wait_up
google-chrome --headless --no-sandbox --window-size=1440,900 --screenshot=shots/first-page.png http://127.0.0.1:8730/ 2>/dev/null
google-chrome --headless --no-sandbox --force-dark-mode --blink-settings=preferredColorScheme=0 --window-size=1440,900 --screenshot=shots/first-page-dark.png http://127.0.0.1:8730/ 2>/dev/null
python3 -m venv venv && venv/bin/pip -q install selenium
venv/bin/python looks/form.py
ls -R "$DUTCHMAN_PRINT_DATA" | head -40
"$image" --quit; echo "AppImage quit: $?"; wait
