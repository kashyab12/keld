#!/bin/sh
# One row of the runtime version matrix (docs/support-matrix.md):
#
#   scripts/version-matrix.sh --device UDID [--phase oracle|all] OUT_DIR
#
# For the booted Simulator device UDID (its runtime and device type), on an
# Apple-silicon Mac:
#  1. the oracle (--phase oracle stops after it): the milestone-1 fixture tools
#     (modules/sable/fixtures/sim/*.m) built and run on the real Simulator, and
#     UIKitTemplate and SandboxDemo (scripts/build-sim-apps.sh) launched with
#     the agent in probe mode (scene settings profile, safe areas), a
#     screenshot, the same tap replayed through the agent, a screenshot. It
#     writes OUT_DIR/row.env (runtime, screen, safe area, tap point), OUT_DIR/m1
#     and OUT_DIR/APP/{scene.profile,real-*.png};
#  2. Sable's half, scripts/matrix-sable.sh, in linux/arm64 Docker on this Mac:
#     the same tools and apps under Sable, compared per pixel below the status
#     bar, into OUT_DIR/summary.txt.
# The nightly lab job (scripts/lab/nightly.py) runs the oracle on the lab's
# Mac host and matrix-sable.sh on a clean Graviton instead. Apple's runtime,
# the SDK-built tools and apps and every frame stay on the machines that ran
# them (OUT_DIR, SABLE_SIM_WORK); nothing is committed.
set -eu
cd "$(dirname "$0")/.."
REPO=$PWD
DEVICE=""
PHASE=all
while [ $# -gt 1 ]; do
  case "$1" in
    --device) DEVICE=$2; shift ;;
    --phase) PHASE=$2; shift ;;
    --skip-m1) ;; # accepted for old callers: milestone 1 is part of every row
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
OUT=${1:?usage: version-matrix.sh --device UDID [--phase oracle|all] OUT_DIR}
[ -n "$DEVICE" ] || { echo "--device UDID is required" >&2; exit 2; }
case "$PHASE" in oracle|all) ;; *) echo "--phase is oracle or all" >&2; exit 2 ;; esac
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
IMAGE=${SABLE_DEV_IMAGE:-sable-arm-dev:latest}
WORK=${SABLE_SIM_WORK:-$OUT/work}
mkdir -p "$OUT" "$WORK/cache" "$WORK/target" "$WORK/agent" "$WORK/apps"
OUT=$(cd "$OUT" && pwd)

boot_build=$(xcrun simctl getenv "$DEVICE" SIMULATOR_RUNTIME_BUILD_VERSION)
info=$(xcrun simctl list -j | python3 -c '
import json, sys, plistlib
d = json.load(sys.stdin)
dev = sys.argv[1]
for rt, ds in d["devices"].items():
    for x in ds:
        if x["udid"] == dev:
            r = next(r for r in d["runtimes"] if r["identifier"] == rt and r["buildversion"] == sys.argv[2])
            t = next(t for t in d["devicetypes"] if t["identifier"] == x["deviceTypeIdentifier"])
            res = t["bundlePath"] + "/Contents/Resources/"
            p = plistlib.load(open(res + "profile.plist", "rb"))
            s = plistlib.load(open(res + "capabilities.plist", "rb"))["capabilities"]["displays"][0]
            print(r["bundlePath"] + "/Contents/Resources/RuntimeRoot")
            print(t["bundlePath"])
            print(r["version"], r["buildversion"], p["modelIdentifier"])
            print(int(s["width"]), int(s["height"]), int(s["scale"]))
            raise SystemExit
raise SystemExit("no such device")' "$DEVICE" "$boot_build")
ROOT=$(echo "$info" | sed -n 1p)
DTYPE=$(echo "$info" | sed -n 2p)
set -- $(echo "$info" | sed -n 3p); VERSION=$1; BUILD=$2; MODEL=$3
set -- $(echo "$info" | sed -n 4p); PW=$1; PH=$2; SCALE=$3
DEVICE_NAME=$(basename "$DTYPE" .simdevicetype)
echo "device $DEVICE: iOS $VERSION ($BUILD), $DEVICE_NAME ${PW}x${PH}@${SCALE}"
echo "runtime root $ROOT"
# iOS 26 and earlier runtimes ship no dyld shared cache: CoreSimulator builds
# it on this Mac when a device boots.
CACHE_DIR=""
if [ ! -f "$ROOT/System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64" ]; then
  CACHE_DIR=$(ls -d /Library/Developer/CoreSimulator/Caches/dyld/*/*."$BUILD" 2>/dev/null | tail -1)
  [ -n "$CACHE_DIR" ] || { echo "no dyld shared cache for $BUILD (boot a device on this runtime once)" >&2; exit 1; }
fi

# 1a. milestone 1 on the real Simulator
rm -rf "$OUT/m1"; mkdir -p "$OUT/m1/bin"
for src in modules/sable/fixtures/sim/*.m; do
  name=$(basename "$src" .m)
  xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 \
    -framework Foundation -framework CoreData -framework Network -framework Security -lsqlite3 "$src" -o "$OUT/m1/bin/$name"
  ref="$OUT/m1/$name.simulator"
  if ! xcrun simctl spawn "$DEVICE" "$OUT/m1/bin/$name" > "$ref" 2> "$ref.stderr"; then
    mv "$ref" "$ref.first"
    mv "$ref.stderr" "$ref.first.stderr"
    echo "retrying native fixture $name (see $ref.first)" >&2
    xcrun simctl spawn "$DEVICE" "$OUT/m1/bin/$name" > "$ref" 2> "$ref.stderr"
  fi
done

# 1b. the apps on the real Simulator
scripts/build-sim-agent.sh "$WORK/agent" >/dev/null
[ -d "$WORK/apps/SandboxDemo.app" ] || scripts/build-sim-apps.sh "$WORK/apps" >/dev/null
AGENT=$WORK/agent/libSableAgent.dylib
PT_W=$((PW / SCALE)); PT_H=$((PH / SCALE))
# The tap: SandboxDemo's "+" button, centred 50 pt right of the middle,
# 449 pt down on a 874 pt screen (iPhone 18 Pro); scaled to this screen.
TAP_X=$((PT_W / 2 + 50)); TAP_Y=$((PT_H * 449 / 874))
printf '{"type":"touch","phase":"began","x":%s,"y":%s}\n{"type":"touch","phase":"ended","x":%s,"y":%s}\n' \
  $TAP_X $TAP_Y $TAP_X $TAP_Y > "$OUT/tap.jsonl"
shot1() { # file: the main display (the first, "primary", on a device with several)
  xcrun simctl io "$DEVICE" screenshot "$1" >/dev/null 2>&1 ||
    xcrun simctl io "$DEVICE" screenshot --display=1 "$1" >/dev/null 2>&1 || true
}
shot() { # file: once two screenshots 1 s apart agree (a busy Mac draws late)
  shot1 "$1"
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    sleep 1
    shot1 "$1.next"
    if cmp -s "$1" "$1.next"; then rm -f "$1.next"; return; fi
    mv "$1.next" "$1"
  done
}
real() { # app bundle-id
  app=$1; bid=$2; d=$OUT/$app; mkdir -p "$d"
  xcrun simctl terminate "$DEVICE" "$bid" >/dev/null 2>&1 || true
  # a fresh install: SandboxDemo saves its count
  xcrun simctl uninstall "$DEVICE" "$bid" >/dev/null 2>&1 || true
  xcrun simctl install "$DEVICE" "$WORK/apps/$app.app"
  SIMCTL_CHILD_DYLD_INSERT_LIBRARIES=$AGENT SIMCTL_CHILD_SABLE_AGENT_PROBE=1 \
  SIMCTL_CHILD_SABLE_AGENT_PROBE_OUT=$d/scene.profile \
    perl -e "alarm 60; exec @ARGV" xcrun simctl launch --console-pty "$DEVICE" "$bid" > "$d/probe.log" 2>&1 || true
  perl -e 'alarm 120; exec @ARGV' xcrun simctl launch "$DEVICE" "$bid" >/dev/null; sleep 6
  shot "$d/real-before.png"
  xcrun simctl terminate "$DEVICE" "$bid" >/dev/null 2>&1 || true
  SIMCTL_CHILD_DYLD_INSERT_LIBRARIES=$AGENT SIMCTL_CHILD_SABLE_AGENT_INPUT=$OUT/tap.jsonl \
    perl -e 'alarm 120; exec @ARGV' xcrun simctl launch "$DEVICE" "$bid" >/dev/null; sleep 9
  shot "$d/real-after.png"
  xcrun simctl terminate "$DEVICE" "$bid" >/dev/null 2>&1 || true
}
bundle_id() { plutil -extract CFBundleIdentifier raw "$WORK/apps/$1.app/Info.plist"; }
for app in UIKitTemplate SandboxDemo; do real $app "$(bundle_id $app)"; done
# safe areas as the real Simulator reports them, for the launch display context
SAFE=$(sed -n 's/.*probe window.*safeArea {\([0-9.]*\), [0-9.]*, \([0-9.]*\), [0-9.]*}.*/\1 \2/p' "$OUT/SandboxDemo/probe.log" | head -1)
set -- ${SAFE:-0 0}; SAFE_TOP=${1%.*}; SAFE_BOTTOM=${2%.*}
cat > "$OUT/row.env" <<EOF
VERSION=$VERSION
BUILD=$BUILD
MODEL=$MODEL
DEVICE_NAME="$DEVICE_NAME"
PW=$PW
PH=$PH
SCALE=$SCALE
SAFE_TOP=$SAFE_TOP
SAFE_BOTTOM=$SAFE_BOTTOM
TAP_X=$TAP_X
TAP_Y=$TAP_Y
EOF
echo "oracle: $OUT/row.env"
[ "$PHASE" = oracle ] && exit 0

# 2. Sable's half in linux/arm64 Docker. Some CoreSimulator profile
# directories appear empty when bind-mounted directly into the Linux VM.
TYPE_COPY="$WORK/devicetypes/$(basename "$DTYPE")"
mkdir -p "$TYPE_COPY/Contents/Resources"
cp "$DTYPE/Contents/Resources/capabilities.plist" "$DTYPE/Contents/Resources/profile.plist" "$TYPE_COPY/Contents/Resources/"
CACHE_ARGS=""
[ -n "$CACHE_DIR" ] && CACHE_ARGS="-v $CACHE_DIR:/sim/dyldcache:ro"
# shellcheck disable=SC2086
docker run --rm --platform linux/arm64 $CACHE_ARGS \
  -v "$REPO":/src -w /src \
  -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
  -v "$ROOT":/sim/root:ro -v "$TYPE_COPY":/sim/devicetype:ro \
  -v "$WORK/apps":/sim/apps:ro -v "$WORK/agent":/sim/agent:ro \
  -v "$WORK/cache":/sim/cache -v "$OUT":/out -e SABLE_SIM_CACHE=/sim/cache \
  "$IMAGE" sh -c "cargo build --release -p sable -q && sh scripts/matrix-sable.sh --sable /target/release/sable \
      --root /sim/root --device-type /sim/devicetype --agent /sim/agent/libSableAgent.dylib --apps /sim/apps \
      ${CACHE_DIR:+--dyld-cache /sim/dyldcache} /out" > "$OUT/sable.log" 2>&1 ||
  { echo "docker run failed (see $OUT/sable.log)" >&2; exit 2; }
cat "$OUT/summary.txt"
