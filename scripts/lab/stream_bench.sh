#!/bin/bash
# Live-stream cost with many phones, on a lab box (docs/lab.md): the
# dashboard's streams (one per phone, framed, scale 0.6) over MJPEG, whole-
# frame WebSocket and tile WebSocket, for a base and a new build of sabled.
#
#   stream_bench.sh BASE_SRC NEW_SRC OUT.jsonl [IDLE SMALL FULL]
#
# Phones: IDLE (default 40) SandboxDemo copies at rest, SMALL (5) running the
# agent's small test animation (a 60 pt square moving: small changes at
# 60 fps) and FULL (5) the full-screen one (every pixel changes). Each group
# is its own daemon, so its CPU is measured separately. iPhone 17 Pro, 3x.
set -eu
BASE=$1 NEW=$2 OUT=$3 IDLE=${4:-40} SMALL=${5:-5} FULL=${6:-5}
W=$HOME/dxbench
R=/lab/apple/runtime/RuntimeRoot DT=/lab/apple/devicetypes
AG=${SABLE_BENCH_AGENT:-/srv/sable/libSableAgent.dylib} APP=/srv/apps/SandboxDemo.app
SECS=${SABLE_BENCH_SECS:-20}
BUILDS=${SABLE_BENCH_BUILDS:-base new}   # which builds to measure
export RUSTUP_HOME=/lab/rustup CARGO_HOME=/lab/cargo PATH=/lab/cargo/bin:$PATH
mkdir -p "$W"
for b in base new; do
  src=$BASE; [ $b = new ] && src=$NEW
  (cd "$src" && CARGO_TARGET_DIR=$W/target-$b nice -n 10 cargo build --release -q -p sable -p sabled)
done
(cd "$NEW" && CARGO_TARGET_DIR=$W/target-new cargo build --release -q -p sabled --example streambench)
BENCH=$W/target-new/release/examples/streambench

start() { # build port animation count
  local b=$1 port=$2 anim=$3 n=$4 H=$W/home-$1-$2 S=$W/target-$1/release/sable
  rm -rf "$H"; mkdir -p "$H"
  if [ -n "$anim" ]; then
    SABLE_HOME=$H SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION=$anim nohup "$S" daemon --listen 127.0.0.1:$port >"$H/daemon.log" 2>&1 &
  else
    SABLE_HOME=$H nohup "$S" daemon --listen 127.0.0.1:$port >"$H/daemon.log" 2>&1 &
  fi
  echo $! >"$H/pid"
  sleep 1
  SABLE_HOME=$H SABLE_ADDR=127.0.0.1:$port "$S" runtime import $R --reference --agent $AG --device-type $DT --accept-apple-license >/dev/null 2>&1
  local t0=$(date +%s)
  for i in $(seq 1 "$n"); do
    SABLE_HOME=$H SABLE_ADDR=127.0.0.1:$port "$S" device create p$i --type 'iPhone 17 Pro' --runtime 'iOS 27.2' >/dev/null
    SABLE_HOME=$H SABLE_ADDR=127.0.0.1:$port "$S" run $APP -d p$i >/dev/null 2>&1 || echo "  launch $b/$port/p$i failed" >&2
  done
  echo "  $b :$port ${anim:-idle} x$n up in $(( $(date +%s) - t0 ))s" >&2
}
stop() { # build port
  local H=$W/home-$1-$2
  SABLE_HOME=$H SABLE_ADDR=127.0.0.1:$2 "$W/target-$1/release/sable" daemon stop >/dev/null 2>&1 || kill "$(cat "$H/pid")" 2>/dev/null || true
}
target() { echo "127.0.0.1:$2=$(cat $W/home-$1-$2/pid)"; }
measure() { # build label mode query targets...
  local b=$1 label=$2 mode=$3 q=$4; shift 4
  local r; r=$("$BENCH" --secs "$SECS" --mode "$mode" --query "$q" "$@")
  echo "{\"build\":\"$b\",\"group\":\"$label\",${r#\{}" | tee -a "$OUT"
}

: >>"$OUT"
DASH='frame=1&scale=0.6&bg=111114'
VIEW='frame=1&touches=1&scale=2&bg=16161a'
for b in $BUILDS; do
  start $b 7601 "" "$IDLE"; start $b 7602 small "$SMALL"; start $b 7603 full "$FULL"
  sleep 5
  modes="mjpeg ws"; [ $b = new ] && modes="mjpeg ws tiles"
  for m in $modes; do
    measure $b idle "$m" "$DASH" "$(target $b 7601)"
    measure $b small "$m" "$DASH" "$(target $b 7602)"
    measure $b full "$m" "$DASH" "$(target $b 7603)"
    measure $b all "$m" "$DASH" "$(target $b 7601)" "$(target $b 7602)" "$(target $b 7603)"
    measure $b small-viewer "$m" "$VIEW" "$(target $b 7602)"
  done
  for p in 7601 7602 7603; do stop $b $p; done
  sleep 3
done
