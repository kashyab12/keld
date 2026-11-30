#!/usr/bin/env bash
# Package FirstFrame as a simulator .app bundle that `sable run` installs:
#   FirstFrame.app/Info.plist   (the committed binary Info.plist)
#   FirstFrame.app/FirstFrame   (default: the SDK-free build committed in
#                                modules/sable/fixtures/bin/firstframe; pass
#                                artifacts/firstframe/FirstFrame-Os for the
#                                Xcode build, which stays on your machine)
# usage: scripts/make-firstframe-app.sh OUT_DIR [EXECUTABLE]
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: make-firstframe-app.sh OUT_DIR [EXECUTABLE]}"
exe="${2:-$root/modules/sable/fixtures/bin/firstframe/FirstFrame-Os-llvm}"
app="$out/FirstFrame.app"
rm -rf "$app"
mkdir -p "$app"
cp "$root/modules/sable/fixtures/apps/FirstFrame/Info.bplist" "$app/Info.plist"
cp "$exe" "$app/FirstFrame"
chmod 755 "$app/FirstFrame"
echo "$app"
