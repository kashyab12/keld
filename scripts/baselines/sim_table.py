#!/usr/bin/env python3
"""Markdown table from sim_baseline.py rows: python3 sim_table.py <run dir>... (rows sorted by N)."""
import json, statistics as st, sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).parent))
from sim_baseline import windows


def worst_frame_window(path):
    d = json.loads(Path(path).read_text()); t0, t1 = d['start_ns'] + 2e9, d['end_ns']
    return min(min(windows([t for t, _ in r['frames']], t0, t1)) for r in d.values() if isinstance(r, dict))


rows = sorted(({**json.loads(p.read_text()), '_dir': p.parent} for d in sys.argv[1:] for p in Path(d).glob('n[0-9]*.json') if p.stem[1:].isdigit()), key=lambda r: r['n'])
h = rows[0]['host'] if rows else {}
print(f"Host: {h.get('name')} {h.get('model')}, {h.get('chip')}, {h.get('cores')} cores ({h.get('perf_cores')}P+{h.get('eff_cores')}E), {h.get('ram_gb'):.0f} GB, macOS {h.get('macos')}\n")
print('| N | holds 30 fps (mean) | worst 1 s window, frames | delivered fps mean / slowest copy | colour-change fps mean / slowest | worst 1 s window (changes) | tap→frame p50 / p95 / max ms | CPU per copy (sim tree / app) | footprint per copy (sim / app) MB | host CPU busy | host mem Δ GB | boot s (max) | load 1m: gate / at measure / after |')
print('|' + '---|' * 13)
for r in rows:
    th, la, us = r['throughput'], r['latency'], r['usage']; u = list(th)
    ff = [th[x]['frames_fps'] for x in u]; cf = [th[x]['change_fps'] for x in u]
    l50 = st.median(la[x]['p50_ms'] for x in u if la[x]['p50_ms']); l95 = max(la[x]['p95_ms'] for x in u if la[x]['p95_ms']); lmax = max(la[x]['max_ms'] for x in u if la[x]['max_ms'])
    cpu = st.mean(us[x]['cpu_pct'] for x in u); acpu = st.mean(us[x]['app_cpu_pct'] for x in u)
    fp = st.mean(us[x]['footprint_mb'] or 0 for x in u); afp = st.mean(us[x]['app_footprint_mb'] or 0 for x in u)
    print(f"| {r['n']} | {'yes' if r['holds_target'] else 'no'} | {worst_frame_window(r['_dir'] / f"n{r['n']}-throughput.json")} | {st.mean(ff):.1f} / {min(ff):.1f} | {st.mean(cf):.1f} / {min(cf):.1f} | {min(th[x]['change_fps_min1s'] for x in u)} | "
          f"{l50:.1f} / {l95:.1f} / {lmax:.1f} | {cpu:.0f}% / {acpu:.0f}% | {fp:.0f} / {afp:.0f} | {us['_host']['cpu_busy_pct']:.0f}% | "
          f"{r['host_mem_used_gb_running'] - r['host_mem_used_gb_before']:.1f} | {max(r['boot_s'].values()):.0f} | {r['load_before'][0]:.1f} / {r['load_at_measure'][0]:.0f} / {r['load_after'][0]:.0f} |")
