#!/bin/zsh
# Detached Simulator density sweep (scripts/baselines/sim_density.py), one N per run under a hard alarm.
trap "" HUP
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer MAKO_THREAD_DATA_DIR=$HOME/lab/out SIM_BUILD_DIR=$HOME/lab/out/baselines
eval "$(/opt/homebrew/bin/brew shellenv)"
L=$HOME/lab/out/sim-density.log; S=$HOME/lab/out/sim-density.state
echo running > $S
limactl stop sable >/dev/null 2>&1
cd $HOME/lab/src-lab   # its own tree: other Fins sync ~/lab/src
for n in 1 2 4 6 8 10 12 14 16; do
  echo "== N=$n start $(date -u +%FT%TZ) load $(sysctl -n vm.loadavg)" >> $L
  first_line=$(( $(wc -l < "$L") + 1 ))
  perl -e 'alarm shift; exec @ARGV' 2400 python3 scripts/baselines/sim_density.py $n --app $HOME/lab/built/apps/SandboxDemo.app \
    --agent $HOME/lab/built/agent/libSableAgent.dylib --load-wait 600 >> $L 2>&1
  rc=$?
  echo "== N=$n exit $rc $(date -u +%FT%TZ)" >> $L
  if [ $rc -ne 0 ]; then
    for u in $(grep -ohE "[0-9A-F-]{36}" $HOME/lab/out/baselines/created-simulators.txt 2>/dev/null | sort -u); do
      xcrun simctl shutdown $u >/dev/null 2>&1; xcrun simctl delete $u >/dev/null 2>&1; done
    echo "== stopped at N=$n (exit $rc)" >> $L; break
  fi
  tail -n "+$first_line" "$L" | grep -q "^N=$n .*holds30=True" || { echo "== N=$n does not hold 30 fps: stop" >> $L; break; }
done
limactl start sable >/dev/null 2>&1
echo "done $(date -u +%FT%TZ)" > $S
