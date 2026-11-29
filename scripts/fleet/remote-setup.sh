#!/usr/bin/env bash
# On the EC2 host: build Sable, the original providers, and FirstFrame from its
# own main.m with the host's open-source clang + rust-lld (no SDK exists here).
# Then check the rebuilt app's frames against the SDK build's frame hashes,
# recorded on the Mac and passed in as data (FRAME1 FRAME_BLUE FRAME_GREEN).
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/../.."
: "${FRAME1:?}" "${FRAME_BLUE:?}" "${FRAME_GREEN:?}"
mkdir -p results
{ uname -srm; lscpu; free -g; nproc; ls /dev/dri /dev/nvidia* 2>&1 || true; lspci 2>/dev/null | grep -i -E 'vga|3d|display|nvidia' || echo 'no display/GPU PCI devices'; } > results/host.txt 2>&1
clang --version | head -1 > results/toolchain.txt
rustc -V >> results/toolchain.txt
cargo build --release 2>&1 | tail -1
bash scripts/build-firstframe.sh    # Linux: providers only; the SDK branch is Darwin-only
bash scripts/fleet/build-firstframe-llvm.sh >> results/toolchain.txt
sha256sum artifacts/firstframe/FirstFrame-*-llvm > results/rebuilt-app-sha256.txt
for engine in interp jit; do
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
