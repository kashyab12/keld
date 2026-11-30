#!/bin/sh
# Build Sable's in-process agent (modules/sable/agent) for the iOS Simulator
# into $1 (default: a temp dir). Output stays on this Mac.
set -eu
cd "$(dirname "$0")/.."
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
OUT=${1:-$(mktemp -d "${TMPDIR:-/tmp}/sable-agent.XXXXXX")}
mkdir -p "$OUT"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 -dynamiclib \
  -framework Foundation -framework CoreGraphics -framework QuartzCore -framework UIKit \
  -install_name /sable/agent/libSableAgent.dylib modules/sable/agent/SableAgent.m -o "$OUT/libSableAgent.dylib"
codesign -s - -f "$OUT/libSableAgent.dylib" >/dev/null 2>&1
echo "$OUT/libSableAgent.dylib"
