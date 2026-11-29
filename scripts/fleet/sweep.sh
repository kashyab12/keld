#!/usr/bin/env bash
# On the EC2 host: fleet sweep. N = 1, 10, 25, 50, 100, then upward until an
# instance drops below 30 fps or any frame fails. Also an unpaced N=1 ceiling.
set -uo pipefail
cd "$(dirname "$0")/../.."
out="${1:-results/sweep}"
dur="${DURATION:-20}"
mkdir -p "$out"
python3 scripts/fleet/fleet.py run --n 1 --rate 0 --duration "$dur" --out "$out/n1-unpaced" | tee -a "$out/brief.jsonl"
for n in 1 10 25 50 100 ${EXTRA:-150 200 250 300 350 400 500 600}; do
  python3 scripts/fleet/fleet.py run --n "$n" --rate 30 --duration "$dur" --out "$out/n$n" | tee -a "$out/brief.jsonl"
  python3 -c "import json,sys; s=json.load(open('$out/n$n/summary.json')); sys.exit(0 if s['sustains_30fps'] else 1)" || { echo "N=$n does not sustain 30 fps; stopping" | tee -a "$out/brief.jsonl"; break; }
done
