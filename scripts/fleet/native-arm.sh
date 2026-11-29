#!/usr/bin/env bash
# On a Graviton (Linux arm64) host: build Sable, rebuild hfa and FirstFrame from
# source with open-source LLVM (no SDK, no Mach-O shipped), then compare the
# native backend with the interpreter and time both. FRAME1/FRAME_BLUE/FRAME_GREEN
# are the SDK build's frame hashes recorded on the Mac, passed in as data.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/../.."
: "${FRAME1:?}" "${FRAME_BLUE:?}" "${FRAME_GREEN:?}"
mkdir -p results
{ uname -srm; lscpu; free -g; nproc; getconf PAGESIZE; } > results/host.txt 2>&1
{ clang --version | head -1; rustc -V; } > results/toolchain.txt
cargo build --release --examples 2>&1 | tail -1
cargo build --release 2>&1 | tail -1
bash scripts/build-firstframe.sh > /dev/null
bash scripts/fleet/build-firstframe-llvm.sh >> results/toolchain.txt
bash scripts/check-fp.sh > results/check-fp.txt 2>&1
tail -1 results/check-fp.txt
for engine in interp native; do
  for app in FirstFrame-Os-llvm FirstFrame-O0-llvm; do
    python3 scripts/firstframe-driver.py --engine "$engine" --app "$app" --runs 4 --seed 7 > "results/driver-$engine-$app.json"
    python3 - "results/driver-$engine-$app.json" <<PY
import json, sys, os
r = json.load(open(sys.argv[1]))
want = {'blue': os.environ['FRAME_BLUE'], 'green': os.environ['FRAME_GREEN']}
for p in r['positive']:
    assert p['frame1_sha256'] == os.environ['FRAME1'], p
    assert p['frame2_sha256'] == want[p['expected']], p
print(sys.argv[1], 'matches the SDK build frame hashes;', len(r['positive']), 'taps; negative controls passed')
PY
  done
done
bench="${CARGO_TARGET_DIR:-target}/release/examples"
for app in FirstFrame-Os-llvm FirstFrame-O0-llvm; do
  d="$(mktemp -d)"
  cp artifacts/firstframe/{UIKit,Foundation,libobjc,libSystem}.dylib "$d/"
  cp "artifacts/firstframe/$app" "$d/FirstFrame-Os"
  for rep in 1 2 3; do
    "$bench/firstframe_bench" "$d" 500 | sed "s/^{/{\"app\":\"$app\",\"rep\":$rep,/"
  done | tee -a results/firstframe-bench.jsonl
  rm -rf "$d"
done
for opt in O0 Os; do
  "$bench/native_bench" "artifacts/fp/hfa-$opt.macho" --main --lib artifacts/fp/libsable_system.dylib --samples 51 | tee -a results/hfa-bench.jsonl
done
# Lifecycle churn (1M alloc/release with dealloc continuations): service-bound.
a=artifacts/firstframe
for rep in 1 2 3; do
  for engine in interp native; do
    start=$(date +%s%N)
    "${CARGO_TARGET_DIR:-target}/release/sable" run "$a/churn-1000000.macho" "$engine" 1000000000 --main \
      --lib "$a/libobjc.dylib" --lib "$a/libSystem.dylib" > /dev/null 2> "results/churn-$engine.stderr"
    echo "{\"program\":\"churn-1000000\",\"rep\":$rep,\"engine\":\"$engine\",\"ms\":$(( ($(date +%s%N) - start) / 1000000 )),\"stderr\":\"$(tr -d '\n' < "results/churn-$engine.stderr")\"}"
  done
done | tee -a results/churn-bench.jsonl
echo NATIVE_ARM_DONE
