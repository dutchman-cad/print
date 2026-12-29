#!/bin/bash
# A new user's first minute on a Mac: checksum, window, drag, open, open again, quit.
set -euo pipefail
mkdir -p shots
sw_vers
dmg=$(ls get/*.dmg)
(cd get && shasum -a 256 -c "$(basename "$dmg").sha256")
hdiutil verify "$dmg" 2>&1 | tail -1
health() { curl -fsS -m 2 http://127.0.0.1:8730/healthz; }
dark() { osascript -e "tell application \"System Events\" to tell appearance preferences to set dark mode to $1" || echo "cannot switch dark mode"; sleep 2; }
for mode in light dark; do
  dark "$([ $mode = dark ] && echo true || echo false)"
  hdiutil attach "$dmg" -noverify | tail -1
  volume=$(ls -d /Volumes/Dutchman\ Print*)
  open "$volume"; sleep 5
  screencapture -x "shots/dmg-$mode.png"
  ls -la "$volume"
  if [ $mode = light ]; then cp -R "$volume/Dutchman Print.app" /Applications/; fi
  osascript -e 'tell application "Finder" to close every window' || true
  hdiutil detach "$volume"
done
dark false
app="/Applications/Dutchman Print.app"
codesign --verify --deep --strict "$app" && echo signature ok
lipo -archs "$app/Contents/MacOS/DutchmanPrint" "$app/Contents/Helpers/dutchman-print" 2>/dev/null || lipo -archs "$app/Contents/MacOS/DutchmanPrint"
open "$app"
for i in $(seq 30); do health && break; sleep 1; done
health; echo " after $i s"
sleep 8; screencapture -x shots/first-open.png
pgrep -fl DutchmanPrint
first=$(pgrep -f 'DutchmanPrint.*--service')
open "$app"; sleep 6
[ "$(pgrep -f 'DutchmanPrint.*--service')" = "$first" ] && echo "second open uses the same service"
screencapture -x shots/second-open.png
ls -la "$HOME/Library/Application Support/Dutchman Print"
"$app/Contents/MacOS/DutchmanPrint" --quit; echo "quit: $?"
sleep 2; ! health 2>/dev/null; ! pgrep -fl DutchmanPrint
# What a browser download shows: the same file with the mark a browser sets.
xattr -w com.apple.quarantine "0081;$(printf %x "$(date +%s)");Safari;" "$app"
(open "$app" || true) & sleep 8; screencapture -x shots/gatekeeper.png
health 2>/dev/null || echo "blocked until allowed, as expected"
