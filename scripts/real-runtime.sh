#!/bin/sh
# Real iOS Simulator runtime under Sable, end to end, on an Apple-silicon Mac:
#
#  1. build the fixture tools (modules/sable/fixtures/sim/*.m) with the
#     iphonesimulator SDK, unmodified;
#  2. run them on the real Simulator (simctl spawn) and check their stdout
#     against fixtures/sim/*.expected (--update rewrites those files);
#  3. build Sable and run tests/real_runtime.rs in linux/arm64 Docker (native,
#     no Rosetta), with this Mac's installed simulator runtime mounted
#     read-only.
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
mkdir -p "$WORK/bin" "$WORK/hostlib" "$WORK/cache" "$WORK/target"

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

# iOS 26 and earlier runtimes ship no dyld shared cache: CoreSimulator builds
# it on this Mac when a device boots. Mount it when the runtime root has none.
CACHE_ARGS=""
if [ ! -f "$ROOT/System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64" ]; then
  RT_BUILD=$(plutil -extract ProductBuildVersion raw "$ROOT/System/Library/CoreServices/SystemVersion.plist")
  CACHE_DIR=$(ls -d /Library/Developer/CoreSimulator/Caches/dyld/*/*."$RT_BUILD" 2>/dev/null | tail -1)
  [ -n "$CACHE_DIR" ] || { echo "no dyld shared cache for $RT_BUILD (boot a device on this runtime once)" >&2; exit 1; }
  CACHE_ARGS="-v $CACHE_DIR:/sim/dyldcache:ro -e SABLE_SIM_DYLD_CACHE=/sim/dyldcache"
fi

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

# The simulator loads three macOS host libraries from /usr/lib/system; Docker
# cannot bind SIP-protected files, so they are copied next to the binaries.
cp /usr/lib/system/libsystem_kernel.dylib /usr/lib/system/libsystem_platform.dylib \
   /usr/lib/system/libsystem_pthread.dylib "$WORK/hostlib/"

# 3. Sable, natively on linux/arm64
docker run --rm --platform linux/arm64 $CACHE_ARGS \
  -v "$REPO":/src -w /src \
  -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
  -v "$ROOT":/sim/root:ro \
  -v "$WORK/bin":/sim/bin:ro \
  -v "$WORK/hostlib":/sim/hostlib:ro \
  -v "$WORK/cache":/sim/cache \
  -e SABLE_SIM_ROOT=/sim/root -e SABLE_SIM_FIXTURES=/sim/bin -e SABLE_SIM_HOST_LIBS=/sim/hostlib \
  -e SABLE_SIM_CACHE=/sim/cache -e SABLE_REQUIRE_SIM=1 \
  ${SABLE_ALLOW_UNTESTED_RUNTIME:+-e SABLE_ALLOW_UNTESTED_RUNTIME=1} \
  "$IMAGE" sh -c 'uname -m && cargo test --release -p sable --test real_runtime -- --nocapture' || status=1

echo "work dir: $WORK"
exit $status
