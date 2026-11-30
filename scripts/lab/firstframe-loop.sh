#!/bin/bash
# FirstFrame under Sable, N times (engine E=native|jit|interp): spawn, frame 1, tap, frame 2, quit. Bounded waits.
# Usage (inside the Sable image): firstframe-loop.sh N. Prints ms per phase.
# Under gVisor: runsc --platform=systrap --network=none do firstframe-loop.sh N
# The last loop runs fixtures from /s (mount modules/sable/fixtures/bin there).
P=$HOME/.local/share/sable/profile; A=$HOME/.local/share/sable/examples/FirstFrame.app; E=${E:-native}
ms(){ echo $(( $(date +%s%N)/1000000 )); }
for i in $(seq 1 ${1:-10}); do
  d=$(mktemp -d); mkfifo $d/in
  t0=$(ms)
  sable run $A/FirstFrame $E --main --lib $P/UIKit.dylib --lib $P/Foundation.dylib --lib $P/libobjc.dylib --lib $P/libSystem.dylib \
    --info-plist $A/Info.plist --input $d/in --frames $d/f 2>$d/err & pid=$!
  exec 3<>$d/in
  k=0; while [ ! -e $d/f/0001.sha256 ] && [ $k -lt 15000 ]; do kill -0 $pid 2>/dev/null || break; k=$((k+1)); sleep 0.002; done; t1=$(ms)
  kill -0 $pid 2>/dev/null && echo '{"type":"touch","phase":"began","x":10,"y":10}' >&3
  k=0; while [ ! -e $d/f/0002.sha256 ] && [ $k -lt 15000 ]; do kill -0 $pid 2>/dev/null || break; k=$((k+1)); sleep 0.002; done; t2=$(ms)
  kill -0 $pid 2>/dev/null && echo '{"type":"quit"}' >&3; exec 3>&-; wait $pid; rc=$?; t3=$(ms)
  echo "run $i first_frame_ms $((t1-t0)) tap_to_frame_ms $((t2-t1)) quit_ms $((t3-t2)) rc $rc"
  [ $rc -ne 0 ] && tail -3 $d/err
  rm -rf $d
done
for f in hello compute workload; do t0=$(ms); sable run /s/$f.macho $E >/dev/null 2>/tmp/e; rc=$?; echo "$f native_ms $(( $(ms)-t0 )) rc $rc"; [ $rc -ne 0 ] && tail -2 /tmp/e; done

