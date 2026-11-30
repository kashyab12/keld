#!/bin/sh
# Density benchmark: N copies of one simulator app under Sable in linux/arm64
# Docker on this Mac (scripts/density-bench.py does the measuring).
#
#   scripts/density.sh --device UDID APP.app N [density-bench options...]
#
# The runtime root and the device type come from the given Simulator device
# (or SABLE_SIM_RUNTIME / SABLE_SIM_DEVICE_TYPE). Apple's runtime, the app and
# the agent built here stay on this Mac: they are bind-mounted read-only into
# local Docker. Work files go to $SABLE_SIM_WORK (default: a temp dir).
set -eu
cd "$(dirname "$0")/.."
REPO=$PWD
DEVICE=""
if [ "${1:-}" = "--device" ]; then DEVICE=$2; shift 2; fi
APP=${1:?usage: density.sh --device UDID APP.app N [options]}
N=${2:?usage: density.sh --device UDID APP.app N [options]}
shift 2
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
IMAGE=${SABLE_DEV_IMAGE:-sable-arm-dev:latest}
WORK=${SABLE_SIM_WORK:-$(mktemp -d "${TMPDIR:-/tmp}/sable-density.XXXXXX")}
mkdir -p "$WORK/hostlib" "$WORK/cache" "$WORK/target" "$WORK/agent"

info=$(xcrun simctl list -j | python3 -c '
import json, sys
d = json.load(sys.stdin)
dev = sys.argv[1]
for rt, ds in d["devices"].items():
    for x in ds:
        if x["udid"] == dev:
            r = next(r for r in d["runtimes"] if r["identifier"] == rt)
            t = next(t for t in d["devicetypes"] if t["identifier"] == x["deviceTypeIdentifier"])
            print(r["bundlePath"] + "/Contents/Resources/RuntimeRoot")
            print(t["bundlePath"])
            raise SystemExit' "${DEVICE:-none}" 2>/dev/null || true)
ROOT=${SABLE_SIM_RUNTIME:-$(echo "$info" | sed -n 1p)}
DTYPE=${SABLE_SIM_DEVICE_TYPE:-$(echo "$info" | sed -n 2p)}
[ -d "$ROOT" ] || { echo "no runtime root (pass --device UDID or set SABLE_SIM_RUNTIME)" >&2; exit 1; }
[ -d "$DTYPE" ] || { echo "no device type (pass --device UDID or set SABLE_SIM_DEVICE_TYPE)" >&2; exit 1; }

scripts/build-sim-agent.sh "$WORK/agent" >/dev/null
cp /usr/lib/system/libsystem_kernel.dylib /usr/lib/system/libsystem_platform.dylib \
   /usr/lib/system/libsystem_pthread.dylib "$WORK/hostlib/"
EXE=$(plutil -extract CFBundleExecutable raw "$APP/Info.plist")

# SIMCTL_CHILD_* variables (agent settings such as SABLE_SCREEN_SCALE) pass through
PASS=$(env | sed -n 's/^\(SIMCTL_CHILD_[A-Za-z0-9_]*\)=.*/-e \1/p' | tr '\n' ' ')
# shellcheck disable=SC2086
docker run --rm --platform linux/arm64 $PASS \
  -v "$REPO":/src -w /src \
  -v "$WORK/target":/target -e CARGO_TARGET_DIR=/target \
  -v "$ROOT":/sim/root:ro \
  -v "$DTYPE":/sim/devicetype:ro \
  -v "$(cd "$(dirname "$APP")" && pwd)/$(basename "$APP")":/sim/app.app:ro \
  -v "$WORK/agent":/sim/agent:ro \
  -v "$WORK/hostlib":/sim/hostlib:ro \
  -v "$WORK/cache":/sim/cache \
  -e SABLE_SIM_HOST_LIBS=/sim/hostlib -e SABLE_SIM_CACHE=/sim/cache \
  "$IMAGE" sh -c "cargo build --release -p sable -q && python3 scripts/density-bench.py \
    --sable /target/release/sable --root /sim/root --device-type /sim/devicetype \
    --agent /sim/agent/libSableAgent.dylib --app /sim/app.app/$EXE -n $N $*"
