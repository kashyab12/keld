#!/bin/sh
# Sable's half of a version-matrix row, on Linux arm64 (no Docker, no Mac):
#
#   scripts/matrix-sable.sh --sable BIN --root RUNTIMEROOT --device-type DIR \
#       --agent DYLIB --apps DIR [--dyld-cache DIR] ROW_DIR
#
# ROW_DIR holds what `scripts/version-matrix.sh --phase oracle` captured on a
# Mac: row.env (runtime, screen, safe area, tap point), m1/bin/* (the fixture
# tools) with m1/*.simulator (what the real Simulator printed), and per app
# scene.profile, real-before.png and real-after.png. This script runs the same
# tools and apps under Sable and writes ROW_DIR/summary.txt in the matrix's
# format (scripts/qualify-report.py reads it).
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
SABLE="" ROOT="" DTYPE="" AGENT="" APPS="" CACHE=""
while [ $# -gt 1 ]; do
  case "$1" in
    --sable) SABLE=$2; shift ;;
    --root) ROOT=$2; shift ;;
    --device-type) DTYPE=$2; shift ;;
    --agent) AGENT=$2; shift ;;
    --apps) APPS=$2; shift ;;
    --dyld-cache) CACHE=$2; shift ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
OUT=${1:?usage: matrix-sable.sh --sable BIN --root ROOT --device-type DIR --agent DYLIB --apps DIR [--dyld-cache DIR] ROW_DIR}
[ -f "$OUT/row.env" ] || { echo "$OUT/row.env missing: run version-matrix.sh --phase oracle on a Mac first" >&2; exit 2; }
. "$OUT/row.env"
export SABLE_ALLOW_UNTESTED_RUNTIME=1 SABLE_SIM_CACHE=${SABLE_SIM_CACHE:-$OUT/cache}
mkdir -p "$SABLE_SIM_CACHE"
[ -n "$CACHE" ] && export SABLE_SIM_DYLD_CACHE=$CACHE
SUMMARY=$OUT/summary.txt
echo "iOS $VERSION ($BUILD) on $DEVICE_NAME" > "$SUMMARY"

# 1. milestone 1: each fixture tool prints what the real Simulator printed
m1=pass
: > "$OUT/m1.log"
for exe in "$OUT"/m1/bin/*; do
  name=$(basename "$exe")
  [ -f "$OUT/m1/$name.simulator" ] || continue
  set --
  if [ "$name" = bridge_tool ]; then
    set -- env SABLE_DAEMON_SERVICES=com.sable.test.bridge "SABLE_TEST_DAEMON=bridgepeer:com.sable.test.bridge:$exe"
  fi
  if timeout 120 "$@" "$SABLE" sim --root "$ROOT" "$exe" > "$OUT/m1/$name.sable" 2> "$OUT/m1/$name.stderr" &&
     diff -u "$OUT/m1/$name.simulator" "$OUT/m1/$name.sable" >> "$OUT/m1.log"; then
    echo "test $name ... ok" >> "$OUT/m1.log"
  else
    m1=FAIL
    echo "test $name ... FAILED" >> "$OUT/m1.log"
    tail -40 "$OUT/m1/$name.stderr" >> "$OUT/m1.log"
  fi
done
if [ "$m1" = pass ]; then echo "milestone1: pass" >> "$SUMMARY"; else echo "milestone1: FAIL (see m1.log)" >> "$SUMMARY"; fi
grep "^test " "$OUT/m1.log" >> "$SUMMARY"

# 2. the apps, with the device the oracle ran on
export SIMCTL_CHILD_SIMULATOR_MODEL_IDENTIFIER=$MODEL SIMCTL_CHILD_SIMULATOR_MAINSCREEN_WIDTH=$PW \
  SIMCTL_CHILD_SIMULATOR_MAINSCREEN_HEIGHT=$PH SIMCTL_CHILD_SIMULATOR_MAINSCREEN_SCALE=$SCALE.000000 \
  SIMCTL_CHILD_SABLE_SCREEN_WIDTH=$PW SIMCTL_CHILD_SABLE_SCREEN_HEIGHT=$PH SIMCTL_CHILD_SABLE_SCREEN_SCALE=$SCALE
if [ "$SAFE_TOP" != 0 ]; then
  export SIMCTL_CHILD_SABLE_SAFE_TOP=$SAFE_TOP SIMCTL_CHILD_SABLE_SAFE_BOTTOM=$SAFE_BOTTOM
fi
for app in UIKitTemplate SandboxDemo; do
  # each app gets its own data container; the sandbox lets the guest read it
  export SABLE_SIM_HOME=$OUT/$app/home
  rm -rf "$SABLE_SIM_HOME"; mkdir -p "$SABLE_SIM_HOME"
  if [ -f "$OUT/$app/scene.profile" ]; then
    cp "$OUT/$app/scene.profile" "$SABLE_SIM_HOME/scene.profile"
    export SIMCTL_CHILD_SABLE_SCENE_PROFILE=$SABLE_SIM_HOME/scene.profile
  else
    unset SIMCTL_CHILD_SABLE_SCENE_PROFILE
  fi
  python3 "$HERE/sim-app-run.py" --sable "$SABLE" --root "$ROOT" --device-type "$DTYPE" \
    --agent "$AGENT" --app "$APPS/$app.app/$app" --out "$OUT/$app/sable" --tap "$TAP_X" "$TAP_Y" > /dev/null 2>&1
done

# 2b. iPad: SandboxDemo in multitasking-sized windows (half the width, as in
# Split View, and 320 pt, as in Slide Over). There is no Simulator oracle for
# these (simctl cannot arrange windows), so the row records the first frame and
# whether the tap on "+" (moved with the window) changes it.
case "$DEVICE_NAME" in iPad*)
  PT_W=$((PW / SCALE)); PT_H=$((PH / SCALE))
  for w in $((PT_W / 2 - 5)) 320; do
    d=$OUT/SandboxDemo/window-$w
    export SABLE_SIM_HOME=$d/home SIMCTL_CHILD_SABLE_SCENE_WIDTH=$w
    rm -rf "$d"; mkdir -p "$SABLE_SIM_HOME"
    unset SIMCTL_CHILD_SABLE_SCENE_PROFILE
    python3 "$HERE/sim-app-run.py" --sable "$SABLE" --root "$ROOT" --device-type "$DTYPE" \
      --agent "$AGENT" --app "$APPS/SandboxDemo.app/SandboxDemo" --out "$d/sable" \
      --tap $((w / 2 + 50)) $((PT_H * 449 / 874)) > /dev/null 2>&1
    first=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("first_frame_s"))' "$d/sable/result.json" 2>/dev/null)
    changed=no
    [ -f "$d/sable/before.png" ] && [ -f "$d/sable/after.png" ] && ! cmp -s "$d/sable/before.png" "$d/sable/after.png" && changed=yes
    echo "SandboxDemo window ${w}x$PT_H: first frame ${first:-none} s, tap changed sable frame: $changed" >> "$SUMMARY"
  done
  unset SIMCTL_CHILD_SABLE_SCENE_WIDTH
  ;;
esac

# 3. compare below the status bar and above the home indicator
Y0=$((SAFE_TOP > 0 ? SAFE_TOP * SCALE : 162))
for app in UIKitTemplate SandboxDemo; do
  d=$OUT/$app
  # SandboxDemo: stop above its floating glass tab bar (83 pt), which Sable does not draw
  [ $app = SandboxDemo ] && Y1=$((PH - 84 * SCALE)) || Y1=$((PH - 34 * SCALE))
  r=$(python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); r.pop("cmd", None); print(json.dumps(r))' "$d/sable/result.json" 2>/dev/null || echo '{}')
  echo "$app sable: $r" >> "$SUMMARY"
  for s in before after; do
    if [ -f "$d/sable/$s.png" ] && [ -f "$d/real-$s.png" ]; then
      echo "$app $s: $(python3 "$HERE/frame-tool.py" diff "$d/real-$s.png" "$d/sable/$s.png" "$d/diff-$s.png" --rows=$Y0:$Y1)" >> "$SUMMARY"
    else
      echo "$app $s: no frame" >> "$SUMMARY"
    fi
  done
  if [ -f "$d/sable/before.png" ] && [ -f "$d/sable/after.png" ]; then
    echo "$app tap changed sable frame: $(cmp -s "$d/sable/before.png" "$d/sable/after.png" && echo no || echo yes)" >> "$SUMMARY"
  fi
  if [ -f "$d/real-before.png" ] && [ -f "$d/real-after.png" ]; then
    echo "$app tap changed real frame (below status bar): $(python3 "$HERE/frame-tool.py" diff "$d/real-before.png" "$d/real-after.png" --rows=$Y0:$Y1 | sed 's/.*identical/identical/')" >> "$SUMMARY"
  fi
done
cat "$SUMMARY"
