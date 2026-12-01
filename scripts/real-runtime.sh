#!/bin/sh
# Real iOS Simulator runtime under Sable, end to end, on an Apple-silicon Mac:
#
#  1. build the fixture tools (modules/sable/fixtures/sim/*.m) with the
#     iphonesimulator SDK, unmodified;
#  2. run them on the real Simulator (simctl spawn) and check their stdout
#     against fixtures/sim/*.expected (--update rewrites those files);
#  3. build the milestone-2 apps (scripts/build-sim-apps.sh) and Sable's agent,
#     and record their frames in linux/arm64 Docker with this Mac's own host
#     libraries (/usr/lib/system/libsystem_{kernel,platform,pthread}.dylib,
#     mounted only for this comparison);
#  4. build Sable and run tests/real_runtime.rs, tests/sandbox.rs (exploit
#     tests), tests/kernel.rs (kqueue/workqueue stress) and tests/zygote.rs (the fork
#     server: tools, per-launch identity, and the apps rendering the same first
#     frame with and without it) in linux/arm64 Docker (native, no Rosetta)
#     with no macOS file in the container: the simulator runtime is mounted
#     read-only and the host libraries are Sable's own. The apps' frames must
#     equal step 3's.
#
# Apple's runtime, SDK and the binaries built here stay on this Mac: they live
# under $SABLE_SIM_WORK (default: a temp dir) and are only bind-mounted into
# local Docker. Nothing is copied into the repository or to another machine.
#
# usage: scripts/real-runtime.sh [--update] [--device UDID] [--no-apps]
#   without --device, a temporary device is created and deleted afterwards
set -eu
cd "$(dirname "$0")/.."
REPO=$PWD
UPDATE=0
DEVICE=""
APPS=1
while [ $# -gt 0 ]; do
  case "$1" in
    --update) UPDATE=1 ;;
    --device) DEVICE=$2; shift ;;
    --no-apps) APPS=0 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
IMAGE=${SABLE_DEV_IMAGE:-sable-arm-dev:latest}
WORK=${SABLE_SIM_WORK:-$(mktemp -d "${TMPDIR:-/tmp}/sable-sim.XXXXXX")}
mkdir -p "$WORK/bin" "$WORK/zbin" "$WORK/hostlib" "$WORK/cache" "$WORK/target" "$WORK/apps" "$WORK/agent" "$WORK/frames"

# A Simulator device of our own (unless --device names one): created here on
# the newest iOS runtime and deleted on exit, so other users' devices are never
# borrowed.
if [ -z "$DEVICE" ]; then
  RT=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
rts = [r for r in json.load(sys.stdin)["runtimes"] if r.get("isAvailable") and r["platform"] == "iOS"]
print(max(rts, key=lambda r: [int(x) for x in r["version"].split(".")])["identifier"] if rts else "")')
  [ -n "$RT" ] || { echo "no available iOS Simulator runtime (install one in Xcode)" >&2; exit 1; }
  DTYPE=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
r = next(r for r in json.load(sys.stdin)["runtimes"] if r["identifier"] == sys.argv[1])
ts = [t for t in r.get("supportedDeviceTypes", []) if t.get("productFamily") == "iPhone"]
print(ts[-1]["identifier"] if ts else "")' "$RT")
  [ -n "$DTYPE" ] || { echo "runtime $RT supports no iPhone device type" >&2; exit 1; }
  DEVICE=$(xcrun simctl create "sable-real-runtime-$$" "$DTYPE" "$RT")
  trap 'xcrun simctl shutdown "$DEVICE" >/dev/null 2>&1; xcrun simctl delete "$DEVICE" >/dev/null 2>&1' EXIT INT TERM
  xcrun simctl boot "$DEVICE"
  echo "created Simulator device $DEVICE ($DTYPE, $RT); it is deleted on exit"
fi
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
DTYPE_DIR=$(xcrun simctl list -j | python3 -c '
import json, sys
d = json.load(sys.stdin)
for ds in d["devices"].values():
    for x in ds:
        if x["udid"] == sys.argv[1]:
            print(next(t["bundlePath"] for t in d["devicetypes"] if t["identifier"] == x["deviceTypeIdentifier"]))
            raise SystemExit' "$DEVICE")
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
    -framework Foundation -framework CoreData -framework Network -framework Security -lsqlite3 "$src" -o "$WORK/bin/$name"
done

# Different signing identifiers, one shared app group. Simulator builds
# carry their iOS entitlements in __TEXT, separate from the ad-hoc signature.
GROUPS_SRC=modules/sable/fixtures/sim/groups
for name in group_tool group_reader; do
  xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 \
    -framework Foundation "$GROUPS_SRC/group_tool.m" \
    -Wl,-sectcreate,__TEXT,__entitlements,"$GROUPS_SRC/groups.plist" -o "$WORK/bin/$name"
  codesign -f -s - -i "dev.sable.$name" "$WORK/bin/$name"
done

# the sandbox exploit fixture as a real Simulator binary (tests/sandbox.rs)
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -O1 \
  modules/sable/fixtures/escape.c -o "$WORK/zbin/escape_tool"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -O2 \
  modules/sable/fixtures/sim/bench/trapbench.c -o "$WORK/zbin/trapbench"
# kernel stress tools (tests/kernel.rs): checked by property
for src in modules/sable/fixtures/sim/stress/*.c; do
  xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -O1 \
    "$src" -o "$WORK/zbin/$(basename "$src" .c)"
done

# the kernel XCTest bundle (tests/kernel.rs), run by the runtime's own xctest
# with XCTest from this Xcode's iPhoneSimulator platform, which is mounted
# read-only for the run and never copied elsewhere
PLAT="$DEVELOPER_DIR/Platforms/iPhoneSimulator.platform/Developer"
rm -rf "$WORK/xctest"; mkdir -p "$WORK/xctest/KernelTests.xctest"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 -bundle \
  -F "$PLAT/Library/Frameworks" -framework XCTest -framework Foundation \
  modules/sable/fixtures/sim/xctest/KernelTests.m -o "$WORK/xctest/KernelTests.xctest/KernelTests"
cp modules/sable/fixtures/sim/xctest/Info.plist "$WORK/xctest/KernelTests.xctest/Info.plist"

# tools whose output is not deterministic (checked by property, not against
# the Simulator): fixtures/sim/zygote
for src in modules/sable/fixtures/sim/zygote/*.m; do
  xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 \
    -framework Foundation "$src" -o "$WORK/zbin/$(basename "$src" .m)"
done
# Sable reads the device type's plists; its macOS executable (a CoreSimulator
# plug-in) stays out of the containers
rm -rf "$WORK/devicetype"
mkdir -p "$WORK/devicetype/Contents"
cp -R "$DTYPE_DIR/Contents/Resources" "$DTYPE_DIR/Contents/Info.plist" "$WORK/devicetype/Contents/"
# the same, under its own name, for sabled's import (tests/real_input.rs)
rm -rf "$WORK/devicetypes"; mkdir -p "$WORK/devicetypes"
cp -R "$WORK/devicetype" "$WORK/devicetypes/$(basename "$DTYPE_DIR")"
APP_ENV="-e SABLE_SIM_NO_APPS=1"
if [ "$APPS" = 1 ]; then
  scripts/build-sim-apps.sh "$WORK/apps" >/dev/null
  scripts/build-sim-agent.sh "$WORK/agent" >/dev/null
  APP_ENV="-e SABLE_SIM_APPS=/sim/apps -e SABLE_SIM_AGENT=/sim/agent/libSableAgent.dylib -e SABLE_SIM_DEVICE_TYPE=/sim/devicetype -e SABLE_SIM_DEVICE_TYPES=/sim/devicetypes -e SABLE_SIM_FRAMES=/sim/frames"
fi

# 2. oracle
status=0
SIMCTL_CHILD_DYLD_FRAMEWORK_PATH="$PLAT/Library/Frameworks:$PLAT/Library/PrivateFrameworks" \
SIMCTL_CHILD_DYLD_LIBRARY_PATH="$PLAT/usr/lib" \
  xcrun simctl spawn "$DEVICE" "$ROOT/Developer/usr/bin/xctest" "$WORK/xctest/KernelTests.xctest" \
  > "$WORK/xctest.simulator" 2>&1 || true
python3 scripts/xctest-normalize.py < "$WORK/xctest.simulator" > "$WORK/xctest.normalized"
if [ "$UPDATE" = 1 ]; then
  cp "$WORK/xctest.normalized" modules/sable/fixtures/sim/xctest/KernelTests.expected
elif ! diff -u modules/sable/fixtures/sim/xctest/KernelTests.expected "$WORK/xctest.normalized"; then
  echo "KernelTests.xctest: the real Simulator no longer prints the committed expected output (rerun with --update)" >&2
  status=1
fi
for src in modules/sable/fixtures/sim/*.m; do
  name=$(basename "$src" .m)
  exe="$WORK/bin/$name"
  xcrun simctl spawn "$DEVICE" "$exe" > "$WORK/$name.simulator"
  if [ "$UPDATE" = 1 ]; then
    cp "$WORK/$name.simulator" "modules/sable/fixtures/sim/$name.expected"
  elif ! diff -u "modules/sable/fixtures/sim/$name.expected" "$WORK/$name.simulator"; then
    echo "$name: the real Simulator no longer prints the committed expected output (rerun with --update)" >&2
    status=1
  fi
done

{
  xcrun simctl spawn "$DEVICE" "$WORK/bin/group_tool"
  xcrun simctl spawn "$DEVICE" "$WORK/bin/group_reader" read
} > "$WORK/groups.simulator"
if [ "$UPDATE" = 1 ]; then
  cp "$WORK/groups.simulator" "$GROUPS_SRC/groups.expected"
elif ! diff -u "$GROUPS_SRC/groups.expected" "$WORK/groups.simulator"; then
  status=1
fi

# the fork-server test runs the Simulator fixtures and the zygote tools together
cp "$WORK"/zbin/* "$WORK/bin/"

sim_docker() {
  # shellcheck disable=SC2086
  docker run --rm --platform linux/arm64 $APP_ENV $CACHE_ARGS \
    ${SABLE_ALLOW_UNTESTED_RUNTIME:+-e SABLE_ALLOW_UNTESTED_RUNTIME=1} \
    -v "$REPO":/src -w /src \
    -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
    -v "$ROOT":/sim/root:ro \
    -v "$WORK/bin":/sim/bin:ro \
    -v "$WORK/cache":/sim/cache \
    -v "$WORK/apps":/sim/apps:ro \
    -v "$WORK/agent":/sim/agent:ro \
    -v "$WORK/devicetype":/sim/devicetype:ro \
    -v "$WORK/devicetypes":/sim/devicetypes:ro \
    -v "$WORK/frames":/sim/frames \
    -v "$WORK/xctest":/sim/xctest:ro \
    -v "$PLAT/Library/Frameworks":/sim/xctest-platform/Library/Frameworks:ro \
    -v "$PLAT/Library/PrivateFrameworks":/sim/xctest-platform/Library/PrivateFrameworks:ro \
    -v "$PLAT/usr/lib":/sim/xctest-platform/usr/lib:ro \
    -e SABLE_SIM_XCTEST=/sim/xctest -e SABLE_SIM_XCTEST_PLATFORM=/sim/xctest-platform \
    -e SABLE_SIM_ROOT=/sim/root -e SABLE_SIM_FIXTURES=/sim/bin \
    -e SABLE_SIM_CACHE=/sim/cache -e SABLE_REQUIRE_SIM=1 "$@"
}

# 3. reference frames with Apple's host libraries (Docker cannot bind
# SIP-protected files, so they are copied next to the build, on the Mac)
if [ "$APPS" = 1 ]; then
  cp /usr/lib/system/libsystem_kernel.dylib /usr/lib/system/libsystem_platform.dylib \
     /usr/lib/system/libsystem_pthread.dylib "$WORK/hostlib/"
  sim_docker -v "$WORK/hostlib":/sim/hostlib:ro -e SABLE_SIM_HOST_LIBS=/sim/hostlib -e SABLE_SIM_FRAMES_WRITE=1 \
    "$IMAGE" sh -c 'cargo test --release -p sable --test real_runtime -- --nocapture apps_' || status=1
fi

# 4. Sable natively on linux/arm64, its own host libraries, no macOS files
sim_docker -e SABLE_REQUIRE_NO_MACOS=1 "$IMAGE" \
  sh -c 'uname -m && cargo test --release --no-fail-fast -p sable --test real_runtime --test zygote --test sandbox --test kernel '"$([ "$APPS" = 1 ] && echo --test real_input)"' -- --nocapture --test-threads 1' || status=1

echo "work dir: $WORK"
exit $status
