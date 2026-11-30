#!/bin/sh
# Qualify an iOS Simulator runtime for Sable in one command, on an
# Apple-silicon Mac with Docker (for a new release or beta, the day it ships):
#
#   scripts/qualify-runtime.sh RUNTIME [OUT_DIR] [--device-type NAME] [--baseline DIR]
#
# RUNTIME is what `xcrun simctl list runtimes` shows: an identifier
# (com.apple.CoreSimulator.SimRuntime.iOS-27-3), a version (27.3) or a build
# (24C5049d). Install it first (`xcodebuild -downloadPlatform iOS -buildVersion
# 27.3` or `xcrun simctl runtime add`). The script:
#  1. creates and boots a Simulator device of its own on the runtime (deleted at
#     the end); booting also makes CoreSimulator build the dyld shared cache for
#     runtimes that ship none;
#  2. checks every selector Sable's agent names against the runtime's classes
#     (fixtures/sim/qualify/agent_selectors.m, run on the real Simulator);
#  3. runs scripts/version-matrix.sh with SABLE_ALLOW_UNTESTED_RUNTIME=1
#     milestone 1, UIKitTemplate and SandboxDemo on the Simulator and under
#     Sable in linux/arm64 Docker, frames and a tap;
#  4. writes OUT_DIR/report.md (scripts/qualify-report.py): PASS, or the first
#     divergence with its symbolized context. --baseline DIR (a version-matrix
#     row of a tested runtime) makes it report only unimplemented calls the
#     tested runtime did not make.
# Exit status: 0 pass, 1 diverged, 2 usage or setup. Everything Apple-made stays
# on this Mac under OUT_DIR. When it passes, add the version to
# loader::TESTED and its row to docs/support-matrix.md.
set -eu
cd "$(dirname "$0")/.."
SEL=""
OUT=""
DTYPE_NAME=""
BASELINE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --device-type) DTYPE_NAME=$2; shift ;;
    --baseline) BASELINE=$2; shift ;;
    -*) echo "unknown option $1" >&2; exit 2 ;;
    *) if [ -z "$SEL" ]; then SEL=$1; elif [ -z "$OUT" ]; then OUT=$1; else echo "extra argument $1" >&2; exit 2; fi ;;
  esac
  shift
done
[ -n "$SEL" ] || { echo "usage: qualify-runtime.sh RUNTIME [OUT_DIR] [--device-type NAME] [--baseline DIR]" >&2; exit 2; }
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
OUT=${OUT:-$(mktemp -d "${TMPDIR:-/tmp}/sable-qualify.XXXXXX")}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)

# the runtime, and a device type it runs: --device-type, else iPhone 15 Pro
# (iOS 17 and later), else the device it is limited to, else its first iPhone
pick=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
sel, want = sys.argv[1], sys.argv[2]
rts = [r for r in json.load(sys.stdin)["runtimes"] if r.get("platform", "iOS") == "iOS"
       and sel in (r["identifier"], r["version"], r["buildversion"], r["name"])]
if not rts:
    sys.exit("no installed iOS runtime matches " + repr(sel) + " (xcrun simctl list runtimes)")
# a general runtime before a device-specific one of the same version
rts.sort(key=lambda r: len(r.get("supportedDeviceTypes", [])), reverse=True)
r = rts[0]
types = [t for t in r.get("supportedDeviceTypes", []) if t.get("productFamily") == "iPhone"]
names = [t["name"] for t in types]
name = want or ("iPhone 15 Pro" if "iPhone 15 Pro" in names else names[0] if names else "")
if not name or name not in names:
    sys.exit("runtime " + r["name"] + " runs no device type " + repr(name) + "; it runs: " + ", ".join(names))
t = next(t for t in types if t["name"] == name)
print(r["identifier"]); print(t["identifier"]); print(r["version"]); print(r["buildversion"])
' "$SEL" "$DTYPE_NAME") || exit 2
RT=$(echo "$pick" | sed -n 1p); DT=$(echo "$pick" | sed -n 2p)
VERSION=$(echo "$pick" | sed -n 3p); BUILD=$(echo "$pick" | sed -n 4p)
echo "qualifying iOS $VERSION ($BUILD) on $DT"

DEVICE=$(xcrun simctl create "sable-qualify-$BUILD-$$" "$DT" "$RT")
trap 'xcrun simctl shutdown "$DEVICE" >/dev/null 2>&1; xcrun simctl delete "$DEVICE" >/dev/null 2>&1' EXIT INT TERM
xcrun simctl boot "$DEVICE"
xcrun simctl bootstatus "$DEVICE" -b >/dev/null 2>&1 || true

# 2. the agent's selectors
mkdir -p "$OUT/tools"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 -framework Foundation \
  modules/sable/fixtures/sim/qualify/agent_selectors.m -o "$OUT/tools/agent_selectors"
python3 -c '
import re, sys
s = open(sys.argv[1]).read()
names = set(re.findall(r"@selector\(([^)]*)\)", s))
for m in re.finditer(r"sel_registerName\(((?:\s*\"[^\"]*\"\s*)+)\)", s):
    names.add("".join(re.findall(r"\"([^\"]*)\"", m.group(1))))
names |= set(re.findall(r"NSSelectorFromString\(@\"([^\"]*)\"\)", s))
print("\n".join(sorted(n for n in names if n)))' modules/sable/agent/SableAgent.m > "$OUT/tools/selectors.in"
xcrun simctl spawn "$DEVICE" "$OUT/tools/agent_selectors" < "$OUT/tools/selectors.in" > "$OUT/selectors.txt" 2>&1 || true

# 3. the row
SABLE_ALLOW_UNTESTED_RUNTIME=1 scripts/version-matrix.sh --device "$DEVICE" "$OUT" > "$OUT/matrix.log" 2>&1 || true

ROOT=$(sed -n 's/^runtime root //p' "$OUT/matrix.log" | head -1)

# 3b. tests/real_input.rs through sabled (typing, gestures, buttons and, where
# the suite has it, rotation), in linux/arm64 Docker with Sable's libsystem
WORK=${SABLE_SIM_WORK:-$OUT/work}
DTYPE_DIR=$(xcrun simctl list devicetypes -j | python3 -c '
import json, sys
print(next(t["bundlePath"] for t in json.load(sys.stdin)["devicetypes"] if t["identifier"] == sys.argv[1]))' "$DT")
rm -rf "$WORK/devicetypes"; mkdir -p "$WORK/devicetypes/$(basename "$DTYPE_DIR")/Contents"
cp -R "$DTYPE_DIR/Contents/Resources" "$DTYPE_DIR/Contents/Info.plist" "$WORK/devicetypes/$(basename "$DTYPE_DIR")/Contents/"
CACHE_ARGS=""
if [ -n "$ROOT" ] && [ ! -f "$ROOT/System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64" ]; then
  C=$(ls -d /Library/Developer/CoreSimulator/Caches/dyld/*/*."$BUILD" 2>/dev/null | tail -1)
  [ -n "$C" ] && CACHE_ARGS="-v $C:/sim/dyldcache:ro -e SABLE_SIM_DYLD_CACHE=/sim/dyldcache"
fi
if [ -n "$ROOT" ]; then
  # shellcheck disable=SC2086
  docker run --rm --platform linux/arm64 $CACHE_ARGS -e SABLE_ALLOW_UNTESTED_RUNTIME=1 \
    -v "$PWD":/src -w /src -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
    -v "$ROOT":/sim/root:ro -v "$WORK/apps":/sim/apps:ro -v "$WORK/agent":/sim/agent:ro \
    -v "$WORK/devicetypes":/sim/devicetypes:ro -v "$WORK/cache":/sim/cache \
    -e SABLE_SIM_ROOT=/sim/root -e SABLE_SIM_APPS=/sim/apps -e SABLE_SIM_AGENT=/sim/agent/libSableAgent.dylib \
    -e SABLE_SIM_DEVICE_TYPES=/sim/devicetypes -e SABLE_SIM_DEVICE_TYPE="/sim/devicetypes/$(basename "$DTYPE_DIR")" \
    -e SABLE_SIM_CACHE=/sim/cache -e SABLE_REQUIRE_SIM=1 \
    "${SABLE_DEV_IMAGE:-sable-arm-dev:latest}" sh -c 'cargo test --release -p sable --test real_input -- --nocapture --test-threads 1' \
    > "$OUT/real_input.log" 2>&1 || true
fi

# 4. the verdict
set -- "$OUT" "$ROOT"
[ -n "$BASELINE" ] && set -- "$@" --baseline "$BASELINE"
python3 scripts/qualify-report.py "$@"
