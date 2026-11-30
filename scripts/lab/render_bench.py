#!/usr/bin/env python3
"""Rendering against docs/bar.md, on a lab box: frame time, frame rate and tap latency.

  python3 render_bench.py [--apple /lab/apple] [--app SandboxDemo] [--ns 1,16] [--env K=V ...] [--cpus N]

Measures, with the agent's own timings (SABLE_AGENT_STATS=1 logs "ca frame: dirty R in X ms"):
  full    SABLE_AGENT_TEST_ANIMATION=full (every frame is a full 3x frame): render ms p50/p99,
          presented fps, and the frame interval spread (jitter)
  small   SABLE_AGENT_TEST_ANIMATION=small: the same for a 60 pt square
  taps    N copies, each tapped on a control that redraws, 40 taps each, every tap on an idle
          app (after 150 ms without a frame, at a random phase of the frame grid): touch-down
          to the next presented frame (the tap's own change), p50/p99 over all copies. The
          first tap after launch (UIKit's cold paths) is reported apart as first_tap_ms
Prints one JSON object. Uses bar_remote.App (the same harness as `lab bar`).
"""
import argparse
import json
import random
import os
import re
import statistics
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bar_remote as B  # noqa: E402

FRAME = re.compile(r'ca frame: dirty \{\{([-\d.]+), ([-\d.]+)\}, \{([-\d.]+), ([-\d.]+)\}\} in ([\d.]+) ms')


def pct(v, q):
    return B.pct(v, q)


def agent_frames(x):
    out = []
    for line in open(x.log.name, errors='replace'):
        m = FRAME.search(line)
        if m:
            w, h, ms = float(m.group(3)), float(m.group(4)), float(m.group(5))
            out.append((w, h, ms))
    return out


def env_for(a, extra):
    e = {'SIMCTL_CHILD_SABLE_AGENT_STATS': '1'}
    for kv in a.env:
        k, v = kv.split('=', 1)
        e[k] = v
        e['SIMCTL_CHILD_' + k] = v
    e.update(extra)
    return e


def prefix(a, i=0):
    """Phone i's own N cores (wrapping over the host's), as a deployment would give each phone."""
    if not a.cpus:
        return None
    n = os.cpu_count()
    cores = sorted({(i * a.cpus + k) % n for k in range(a.cpus)})
    return ['taskset', '-c', ','.join(map(str, cores))]


def animation(a, work, kind):
    x = B.App(a, a.app_path, work, 'anim-' + kind, env_for(a, {'SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION': kind}), prefix(a))
    if not B.wait_first([x], a.launch_timeout):
        tail = open(x.log.name).read()[-800:]
        x.stop()
        return {'error': 'no first frame: ' + tail}
    time.sleep(2)
    t0 = time.monotonic()
    c0 = B.cpu_s(x.proc.pid)
    time.sleep(a.seconds)
    t1 = time.monotonic()
    cpu = B.cpu_s(x.proc.pid) - c0
    with x.lock:
        ft = [f for f in x.frame_times if t0 <= f < t1]
    x.stop()
    iv = [1000 * (b - a_) for a_, b in zip(ft, ft[1:])]
    fr = agent_frames(x)
    big = [ms for w, h, ms in fr if w * h >= 0.9 * a.px]
    allms = [ms for _, _, ms in fr]
    r = {'fps': round(len(ft) / (t1 - t0), 1), 'cpu_pct': round(100 * cpu / (t1 - t0), 1),
         'interval_ms': {'p50': pct(iv, 0.5), 'p99': pct(iv, 0.99), 'max': pct(iv, 1.0),
                         'over_20ms': sum(1 for v in iv if v > 20)},
         'render_ms': {'n': len(allms), 'p50': pct(allms, 0.5), 'p99': pct(allms, 0.99)}}
    if big:
        r['full_frame_render_ms'] = {'n': len(big), 'p50': pct(big, 0.5), 'p99': pct(big, 0.99)}
    return r


def taps(a, work, n):
    apps = [B.App(a, a.app_path, work, f'tap{n}-{i}', env_for(a, {}), prefix(a, i)) for i in range(n)]
    up = B.wait_first(apps, a.launch_timeout * max(1, n / 8))
    time.sleep(a.settle)
    # the first tap after launch runs UIKit's cold paths: reported apart, not in p50/p99
    c0 = time.monotonic()
    for x in up:
        x.tap(*a.tap, hold=0.03)
    time.sleep(1.0)
    cold = [l for x in up for l in x.latencies(c0)[:1]]
    t0 = time.monotonic()

    def quiet(x, gap=0.15, limit=1.5):
        # until the app has presented nothing for `gap` s (the last tap's animations are over)
        t0 = time.monotonic()
        while time.monotonic() - t0 < limit:
            with x.lock:
                last = x.frame_times[-1] if x.frame_times else 0
            if time.monotonic() - last >= gap:
                return
            time.sleep(0.01)

    def run(x):
        rnd = random.Random(id(x))
        for _ in range(a.taps):
            quiet(x)
            time.sleep(rnd.uniform(0, 1 / 60))  # any phase of the display's frame grid
            x.tap(*a.tap, hold=0.03)
    th = [threading.Thread(target=run, args=(x,)) for x in up]
    for t in th:
        t.start()
    for t in th:
        t.join()
    time.sleep(0.5)
    lat = []
    for x in up:
        lat += x.latencies(t0)
    fr = []
    for x in up:
        fr += [ms for _, _, ms in agent_frames(x)]
    for x in apps:
        x.stop()
    return {'n': n, 'launched': len(up), 'taps': a.taps * len(up), 'answered': len(lat),
            'first_tap_ms': {'p50': pct(cold, 0.5), 'max': pct(cold, 1.0)},
            'p50': pct(lat, 0.5), 'p90': pct(lat, 0.9), 'p99': pct(lat, 0.99), 'max': pct(lat, 1.0),
            'render_ms_p50': pct(fr, 0.5), 'render_ms_p99': pct(fr, 0.99)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--sable', default='/lab/target/release/sable')
    ap.add_argument('--apple', default='/lab/apple')
    ap.add_argument('--agent', default='')
    ap.add_argument('--device', default='iPhone 18 Pro')
    ap.add_argument('--app', default='SandboxDemo')
    ap.add_argument('--tap', default='251,449')
    ap.add_argument('--ns', default='1,16')
    ap.add_argument('--taps', type=int, default=40)
    ap.add_argument('--seconds', type=float, default=10)
    ap.add_argument('--settle', type=float, default=3)
    ap.add_argument('--launch-timeout', type=float, default=60)
    ap.add_argument('--only', default='full,small,taps')
    ap.add_argument('--env', action='append', default=[], help='K=V for sable and the guest (both)')
    ap.add_argument('--cpus', type=int, default=0, help='a CPU budget per phone: SABLE_CPUS=N and taskset to N cores')
    a = ap.parse_args()
    if a.cpus:
        a.env.append(f'SABLE_CPUS={a.cpus}')
    a.root = os.path.join(a.apple, 'runtime', 'RuntimeRoot')
    a.hostlib = ''
    a.agent = a.agent or os.path.join(a.apple, 'agent', 'libSableAgent.dylib')
    a.device_type = os.path.join(a.apple, 'devicetypes', a.device + '.simdevicetype')
    a.cache = '/lab/cache'
    a.exit_after = 900
    a.app_path = os.path.join(a.apple, 'apps', a.app + '.app')
    a.tap = [float(v) for v in a.tap.split(',')]
    import plistlib
    dt = plistlib.load(open(os.path.join(a.device_type, 'Contents', 'Resources', 'profile.plist'), 'rb'))
    a.px = dt.get('mainScreenWidth', 1206) * dt.get('mainScreenHeight', 2622)
    work = '/tmp/lab-render'
    os.system(f'rm -rf {work}')
    os.makedirs(work)
    only = a.only.split(',')
    res = {'loadavg_start': open('/proc/loadavg').read().split()[:3], 'device': a.device, 'app': a.app, 'env': a.env}
    for k in ('full', 'small'):
        if k in only:
            res['anim_' + k] = animation(a, work, k)
            print(k, json.dumps(res['anim_' + k]), file=sys.stderr, flush=True)
    if 'taps' in only:
        res['taps'] = []
        for n in [int(v) for v in a.ns.split(',')]:
            r = taps(a, work, n)
            res['taps'].append(r)
            print('taps', json.dumps(r), file=sys.stderr, flush=True)
    res['loadavg_end'] = open('/proc/loadavg').read().split()[:3]
    print(json.dumps(res, indent=1))


if __name__ == '__main__':
    main()
