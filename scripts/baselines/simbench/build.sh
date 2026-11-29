#!/bin/bash
# Build simbench against FBSimulatorControl from AXe v1.8.0 (MIT), pinned by sha256, the way
# iphone-sandbox's phoned/build.sh does. Deps and output go to $MAKO_THREAD_DATA_DIR/baselines.
set -euo pipefail
export DEVELOPER_DIR=${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}
D=$MAKO_THREAD_DATA_DIR/baselines; DEPS=$D/deps
if [ ! -d "$DEPS/axe-dl/Frameworks" ]; then
  mkdir -p "$DEPS/axe-dl"; curl -fsSL -o "$DEPS/axe-dl/axe.tgz" https://github.com/cameroncooke/AXe/releases/download/v1.8.0/AXe-macOS-v1.8.0-universal.tar.gz
  echo "7b76340b72e90d0f211bc7c4636f15009076eff07acef2f2b632b175debd8834  $DEPS/axe-dl/axe.tgz" | shasum -a 256 -c -
  tar xzf "$DEPS/axe-dl/axe.tgz" -C "$DEPS/axe-dl" Frameworks
  for f in "$DEPS"/axe-dl/Frameworks/*.framework/Versions/A/Modules/*.swiftmodule/*.swiftinterface; do
    sed -i '' -E 's/([^A-Za-z_])IOSurface\.IOSurface([^A-Za-z_])/\1IOSurface\2/g; s/([^A-Za-z_])FBSimulatorControl\.([A-Za-z_])/\1\2/g' "$f"
  done
fi
mkdir -p "$D/bin"
swiftc -O -swift-version 5 -F "$DEPS/axe-dl/Frameworks" -I "$DEPS/idb/PrivateHeaders" -Xcc "-I$DEPS/idb/PrivateHeaders" \
  -framework FBSimulatorControl -framework FBControlCore -Xlinker -rpath -Xlinker "$DEPS/axe-dl/Frameworks" \
  "$(dirname "$0")/main.swift" -o "$D/bin/simbench"
echo "$D/bin/simbench"
