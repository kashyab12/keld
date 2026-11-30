#!/bin/sh
# Real iOS Simulator runtime under Sable, end to end, on an Apple-silicon Mac:
#
#  1. build the fixture tools (modules/sable/fixtures/sim/*.m) with the
#     iphonesimulator SDK, unmodified;
#  2. run them on the real Simulator (simctl spawn) and check their stdout
#     against fixtures/sim/*.expected (--update rewrites those files);
#  3. build the milestone-2 apps and Sable's agent, and record their frames
#     in linux/arm64 Docker with this Mac's own host libraries
#     (/usr/lib/system/libsystem_{kernel,platform,pthread}.dylib, mounted only
#     for this comparison);
#  4. build Sable and run tests/real_runtime.rs in linux/arm64 Docker (native,
#     no Rosetta) with no macOS file in the container: the simulator runtime is
#     mounted read-only and the host libraries are Sable's own. The apps'
#     frames must equal step 3's.
#
# Apple's runtime, SDK and the binaries built here stay on this Mac: they live
# under $SABLE_SIM_WORK (default: a temp dir) and are only bind-mounted into
# local Docker. Nothing is copied into the repository or to another machine.
#
# usage: scripts/real-runtime.sh [--update] [--device UDID]
set -eu
cd "$(dirname "$0")/.."
REPO=$PWD
UPDATE=0
DEVICE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --update) UPDATE=1 ;;
    --device) DEVICE=$2; shift ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
IMAGE=${SABLE_DEV_IMAGE:-sable-arm-dev:latest}
WORK=${SABLE_SIM_WORK:-$(mktemp -d "${TMPDIR:-/tmp}/sable-sim.XXXXXX")}
mkdir -p "$WORK/bin" "$WORK/hostlib" "$WORK/cache" "$WORK/target" "$WORK/apps" "$WORK/agent" "$WORK/frames"

# A booted iOS device and its runtime root.
if [ -z "$DEVICE" ]; then
  DEVICE=$(xcrun simctl list devices booted -j | python3 -c '
import json, sys
for rt, ds in json.load(sys.stdin)["devices"].items():
    for d in ds:
        if d["state"] == "Booted" and "iOS" in rt:
            print(d["udid"]); raise SystemExit')
fi
[ -n "$DEVICE" ] || { echo "no booted iOS Simulator device (boot one, or pass --device)" >&2; exit 1; }
ROOT=$(xcrun simctl list devices -j | python3 -c '
import json, sys
dev = sys.argv[1]
data = json.load(sys.stdin)["devices"]
rt = next(rt for rt, ds in data.items() for d in ds if d["udid"] == dev)
print(rt)' "$DEVICE")
ROOT=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
want = sys.argv[1]
for r in json.load(sys.stdin)["runtimes"]:
    if r["identifier"] == want:
        print(r["runtimeRoot"]); raise SystemExit' "$ROOT")
echo "device $DEVICE, runtime root $ROOT"

# 1. build
for src in modules/sable/fixtures/sim/*.m; do
  name=$(basename "$src" .m)
  xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 \
    -framework Foundation "$src" -o "$WORK/bin/$name"
done

# 2. oracle
status=0
for exe in "$WORK"/bin/*; do
  name=$(basename "$exe")
  xcrun simctl spawn "$DEVICE" "$exe" > "$WORK/$name.simulator"
  if [ "$UPDATE" = 1 ]; then
    cp "$WORK/$name.simulator" "modules/sable/fixtures/sim/$name.expected"
  elif ! diff -u "modules/sable/fixtures/sim/$name.expected" "$WORK/$name.simulator"; then
    echo "$name: the real Simulator no longer prints the committed expected output (rerun with --update)" >&2
    status=1
  fi
done

DTYPE=$(xcrun simctl list -j | python3 -c '
import json, sys
d = json.load(sys.stdin)
for ds in d["devices"].values():
    for x in ds:
        if x["udid"] == sys.argv[1]:
            print(next(t["bundlePath"] for t in d["devicetypes"] if t["identifier"] == x["deviceTypeIdentifier"]))
            raise SystemExit' "$DEVICE")
# Sable reads the device type's plists; its macOS executable (a CoreSimulator
# plug-in) stays out of the container
rm -rf "$WORK/devicetype"
mkdir -p "$WORK/devicetype/Contents"
cp -R "$DTYPE/Contents/Resources" "$DTYPE/Contents/Info.plist" "$WORK/devicetype/Contents/"
DTYPE=$WORK/devicetype
scripts/build-sim-apps.sh "$WORK/apps" >/dev/null
scripts/build-sim-agent.sh "$WORK/agent" >/dev/null

sim_docker() {
  docker run --rm --platform linux/arm64 \
    -v "$REPO":/src -w /src \
    -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
    -v "$WORK/bin":/sim/bin:ro -v "$WORK/apps":/sim/apps:ro -v "$WORK/agent":/sim/agent:ro \
    -v "$WORK/cache":/sim/cache -v "$WORK/frames":/sim/frames \
    -e SABLE_SIM_ROOT=/sim/root -e SABLE_SIM_FIXTURES=/sim/bin -e SABLE_SIM_APPS=/sim/apps \
    -e SABLE_SIM_AGENT=/sim/agent/libSableAgent.dylib -e SABLE_SIM_DEVICE_TYPE=/sim/devicetype \
    -e SABLE_SIM_FRAMES=/sim/frames -e SABLE_SIM_CACHE=/sim/cache -e SABLE_REQUIRE_SIM=1 \
    -v "$ROOT":/sim/root:ro -v "$DTYPE":/sim/devicetype:ro "$@"
}
TEST="cargo test --release -p sable --test real_runtime -- --nocapture --test-threads 1"

# 3. reference frames with Apple's host libraries (Docker cannot bind
# SIP-protected files, so they are copied next to the build, on the Mac)
cp /usr/lib/system/libsystem_kernel.dylib /usr/lib/system/libsystem_platform.dylib \
   /usr/lib/system/libsystem_pthread.dylib "$WORK/hostlib/"
sim_docker -v "$WORK/hostlib":/sim/hostlib:ro -e SABLE_SIM_HOST_LIBS=/sim/hostlib -e SABLE_SIM_FRAMES_WRITE=1 \
  "$IMAGE" sh -c "$TEST apps_" || status=1

# 4. Sable's own host libraries, no macOS files in the container
sim_docker -e SABLE_REQUIRE_NO_MACOS=1 "$IMAGE" sh -c "uname -m && $TEST" || status=1

echo "work dir: $WORK"
exit $status
