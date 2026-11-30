#!/bin/sh
# One row of the runtime version matrix (docs/support-matrix.md), on an
# Apple-silicon Mac with Docker:
#
#   scripts/version-matrix.sh --device UDID [--skip-m1] OUT_DIR
#
# For the booted Simulator device UDID (its runtime and device type):
#  1. milestone 1: scripts/real-runtime.sh (fixture tools on the Simulator and
#     under Sable in linux/arm64 Docker);
#  2. on the real Simulator: UIKitTemplate and SandboxDemo (scripts/build-sim-apps.sh)
#     with the agent in probe mode (scene settings profile, safe areas), a
#     screenshot, and the same tap replayed through the agent, then a screenshot;
#  3. under Sable in Docker: each app launched with the agent, the captured
#     scene profile and the device type, one tap through --input
#     (scripts/sim-app-run.py), frames before and after;
#  4. per-pixel comparison below the status bar (scripts/frame-tool.py diff).
# OUT_DIR/summary.txt holds the row. Apple's runtime, the SDK-built apps and
# every frame stay on this Mac (OUT_DIR, SABLE_SIM_WORK); nothing is committed.
set -eu
cd "$(dirname "$0")/.."
REPO=$PWD
DEVICE=""
SKIP_M1=0
while [ $# -gt 1 ]; do
  case "$1" in
    --device) DEVICE=$2; shift ;;
    --skip-m1) SKIP_M1=1 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
OUT=${1:?usage: version-matrix.sh --device UDID [--skip-m1] OUT_DIR}
[ -n "$DEVICE" ] || { echo "--device UDID is required" >&2; exit 2; }
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
IMAGE=${SABLE_DEV_IMAGE:-sable-arm-dev:latest}
WORK=${SABLE_SIM_WORK:-$OUT/work}
mkdir -p "$OUT" "$WORK/hostlib" "$WORK/cache" "$WORK/target" "$WORK/agent" "$WORK/apps"
OUT=$(cd "$OUT" && pwd)

info=$(xcrun simctl list -j | python3 -c '
import json, sys, plistlib
d = json.load(sys.stdin)
dev = sys.argv[1]
for rt, ds in d["devices"].items():
    for x in ds:
        if x["udid"] == dev:
            r = next(r for r in d["runtimes"] if r["identifier"] == rt)
            t = next(t for t in d["devicetypes"] if t["identifier"] == x["deviceTypeIdentifier"])
            res = t["bundlePath"] + "/Contents/Resources/"
            p = plistlib.load(open(res + "profile.plist", "rb"))
            s = plistlib.load(open(res + "capabilities.plist", "rb"))["capabilities"]["displays"][0]
            print(r["bundlePath"] + "/Contents/Resources/RuntimeRoot")
            print(t["bundlePath"])
            print(r["version"], r["buildversion"], p["modelIdentifier"])
            print(int(s["width"]), int(s["height"]), int(s["scale"]))
            raise SystemExit
raise SystemExit("no such device")' "$DEVICE")
ROOT=$(echo "$info" | sed -n 1p)
DTYPE=$(echo "$info" | sed -n 2p)
set -- $(echo "$info" | sed -n 3p); VERSION=$1; BUILD=$2; MODEL=$3
set -- $(echo "$info" | sed -n 4p); PW=$1; PH=$2; SCALE=$3
echo "device $DEVICE: iOS $VERSION ($BUILD), $(basename "$DTYPE") ${PW}x${PH}@${SCALE}"
echo "runtime root $ROOT"
# iOS 26 and earlier runtimes ship no dyld shared cache: CoreSimulator builds
# it on this Mac when a device boots. Mount it when the runtime root has none.
CACHE_ARGS=""
if [ ! -f "$ROOT/System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64" ]; then
  RT_BUILD=$(plutil -extract ProductBuildVersion raw "$ROOT/System/Library/CoreServices/SystemVersion.plist")
  CACHE_DIR=$(ls -d /Library/Developer/CoreSimulator/Caches/dyld/*/*."$RT_BUILD" 2>/dev/null | tail -1)
  [ -n "$CACHE_DIR" ] || { echo "no dyld shared cache for $RT_BUILD (boot a device on this runtime once)" >&2; exit 1; }
  CACHE_ARGS="-v $CACHE_DIR:/sim/dyldcache:ro -e SABLE_SIM_DYLD_CACHE=/sim/dyldcache"
fi

SUMMARY=$OUT/summary.txt
echo "iOS $VERSION ($BUILD) on $(basename "$DTYPE" .simdevicetype)" > "$SUMMARY"

# 1. milestone 1
if [ "$SKIP_M1" = 0 ]; then
  if SABLE_SIM_WORK=$WORK scripts/real-runtime.sh --device "$DEVICE" > "$OUT/m1.log" 2>&1; then
    echo "milestone1: pass" >> "$SUMMARY"
  else
    echo "milestone1: FAIL (see m1.log)" >> "$SUMMARY"
  fi
  grep -E "^test |test result" "$OUT/m1.log" >> "$SUMMARY" || true
fi

# 2. the real Simulator
scripts/build-sim-agent.sh "$WORK/agent" >/dev/null
[ -d "$WORK/apps/SandboxDemo.app" ] || scripts/build-sim-apps.sh "$WORK/apps" >/dev/null
cp /usr/lib/system/libsystem_kernel.dylib /usr/lib/system/libsystem_platform.dylib \
   /usr/lib/system/libsystem_pthread.dylib "$WORK/hostlib/"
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
  xcrun simctl launch "$DEVICE" "$bid" >/dev/null; sleep 6
  shot "$d/real-before.png"
  xcrun simctl terminate "$DEVICE" "$bid" >/dev/null 2>&1 || true
  SIMCTL_CHILD_DYLD_INSERT_LIBRARIES=$AGENT SIMCTL_CHILD_SABLE_AGENT_INPUT=$OUT/tap.jsonl \
    xcrun simctl launch "$DEVICE" "$bid" >/dev/null; sleep 9
  shot "$d/real-after.png"
  xcrun simctl terminate "$DEVICE" "$bid" >/dev/null 2>&1 || true
}
bundle_id() { plutil -extract CFBundleIdentifier raw "$WORK/apps/$1.app/Info.plist"; }
for app in UIKitTemplate SandboxDemo; do real $app "$(bundle_id $app)"; done
# safe areas as the real Simulator reports them, for the launch display context
SAFE=$(sed -n 's/.*probe window.*safeArea {\([0-9.]*\), [0-9.]*, \([0-9.]*\), [0-9.]*}.*/\1 \2/p' "$OUT/SandboxDemo/probe.log" | head -1)
set -- ${SAFE:-0 0}; SAFE_TOP=$1; SAFE_BOTTOM=$2

# 3. Sable
PASS="-e SIMCTL_CHILD_SIMULATOR_MODEL_IDENTIFIER=$MODEL -e SIMCTL_CHILD_SIMULATOR_MAINSCREEN_WIDTH=$PW -e SIMCTL_CHILD_SIMULATOR_MAINSCREEN_HEIGHT=$PH -e SIMCTL_CHILD_SIMULATOR_MAINSCREEN_SCALE=$SCALE.000000 -e SIMCTL_CHILD_SABLE_SCREEN_WIDTH=$PW -e SIMCTL_CHILD_SABLE_SCREEN_HEIGHT=$PH -e SIMCTL_CHILD_SABLE_SCREEN_SCALE=$SCALE"
[ "$SAFE_TOP" = 0 ] || PASS="$PASS -e SIMCTL_CHILD_SABLE_SAFE_TOP=$SAFE_TOP -e SIMCTL_CHILD_SABLE_SAFE_BOTTOM=$SAFE_BOTTOM"
PASS="$PASS $(env | sed -n 's/^\(SIMCTL_CHILD_[A-Za-z0-9_]*\)=.*/-e \1/p' | tr '\n' ' ')"
# shellcheck disable=SC2086
docker run --rm --platform linux/arm64 $PASS $CACHE_ARGS \
  -v "$REPO":/src -w /src \
  -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
  -v "$ROOT":/sim/root:ro -v "$DTYPE":/sim/devicetype:ro \
  -v "$WORK/apps":/sim/apps:ro -v "$WORK/agent":/sim/agent:ro \
  -v "$WORK/hostlib":/sim/hostlib:ro -v "$WORK/cache":/sim/cache -v "$OUT":/out \
  -e SABLE_SIM_HOST_LIBS=/sim/hostlib -e SABLE_SIM_CACHE=/sim/cache \
  ${SABLE_ALLOW_UNTESTED_RUNTIME:+-e SABLE_ALLOW_UNTESTED_RUNTIME=1} \
  "$IMAGE" sh -c "cargo build --release -p sable -q && for app in UIKitTemplate SandboxDemo; do
      [ -f /out/\$app/scene.profile ] && export SIMCTL_CHILD_SABLE_SCENE_PROFILE=/out/\$app/scene.profile || unset SIMCTL_CHILD_SABLE_SCENE_PROFILE
      python3 scripts/sim-app-run.py --sable /target/release/sable --root /sim/root --device-type /sim/devicetype \
        --agent /sim/agent/libSableAgent.dylib --app /sim/apps/\$app.app/\$app --out /out/\$app/sable --tap $TAP_X $TAP_Y
    done" > "$OUT/sable.log" 2>&1 || echo "docker run failed (see sable.log)" >> "$SUMMARY"

# 4. compare below the status bar (54 pt on Dynamic Island phones) and above the home indicator
Y0=$((SAFE_TOP > 0 ? (SAFE_TOP + 0) * SCALE : 162)); Y1=$((PH - 34 * SCALE))
for app in UIKitTemplate SandboxDemo; do
  d=$OUT/$app
  # SandboxDemo: stop above its floating glass tab bar (83 pt), which Sable does not draw
  [ $app = SandboxDemo ] && Y1=$((PH - 84 * SCALE)) || Y1=$((PH - 34 * SCALE))
  r=$(python3 -c 'import json,sys; print(json.dumps(json.load(open(sys.argv[1]))))' "$d/sable/result.json" 2>/dev/null || echo '{}')
  echo "$app sable: $r" >> "$SUMMARY"
  for s in before after; do
    if [ -f "$d/sable/$s.png" ] && [ -f "$d/real-$s.png" ]; then
      echo "$app $s: $(python3 scripts/frame-tool.py diff "$d/real-$s.png" "$d/sable/$s.png" "$d/diff-$s.png" --rows=$Y0:$Y1)" >> "$SUMMARY"
    else
      echo "$app $s: no frame" >> "$SUMMARY"
    fi
  done
  if [ -f "$d/sable/before.png" ] && [ -f "$d/sable/after.png" ]; then
    echo "$app tap changed sable frame: $(cmp -s "$d/sable/before.png" "$d/sable/after.png" && echo no || echo yes)" >> "$SUMMARY"
  fi
  if [ -f "$d/real-before.png" ] && [ -f "$d/real-after.png" ]; then
    echo "$app tap changed real frame (below status bar): $(python3 scripts/frame-tool.py diff "$d/real-before.png" "$d/real-after.png" --rows=$Y0:$Y1 | sed 's/.*identical/identical/')" >> "$SUMMARY"
  fi
done
cat "$SUMMARY"
