#!/usr/bin/env python3
"""Baseline B: the same workload as Sable's density runs, on Apple's real Simulator on this Mac.

For each N: N fresh Simulators of DEVTYPE (default iPhone 18 Pro, the device Sable uses), booted
headless; SandboxDemo installed and launched with Sable's agent injected
(SIMCTL_CHILD_DYLD_INSERT_LIBRARIES) running SABLE_AGENT_TEST_ANIMATION=small. That is the same
compositor animation, redrawing every display frame, that `scripts/lab/bar_remote.py` runs under Sable.
simbench then taps every phone twice a second and records every frame the phone's screen
presents (IOSurface seed changes). Per N: presented fps per phone, tap -> next frame, boot time,
CPU and memory per phone (sim_baseline.py's sampler), host memory used. Holds a rate when every
phone booted and the median phone reaches 98% of it (Sable's rule).

  sim_density.py --app SandboxDemo.app --agent libSableAgent.dylib 1 2 4 6 8 10 12
Results: $MAKO_THREAD_DATA_DIR/baselines/density/<run>/nN.json; every Simulator it made is deleted.
"""
import argparse, json, os, plistlib, statistics, subprocess, sys, threading, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import sim_baseline as S  # noqa: E402  simctl, sampler, quiet gate, ledger, host info

DEVTYPE = 'com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro'


def pct(v, q):
    v = sorted(v)
    return round(v[min(len(v) - 1, int(q * len(v)))], 2) if v else None


def analyse(d, warm=2):
    """Presented fps per phone (1 s windows after `warm`) and tap -> next presented frame."""
    t0, t1 = d['start_ns'] + warm * 1e9, d['end_ns']
    out = {}
    for u, r in d.items():
        if not isinstance(r, dict):
            continue
        frames = [t for t, _ in r['frames']]
        fps = S.windows(frames, t0, t1)
        lat = []
        for t, _, _ in r['taps']:
            if t < t0:
                continue
            nxt = next((f for f in frames if f > t), None)
            if nxt is not None:
                lat.append((nxt - t) / 1e6)
        out[u] = dict(fps_mean=statistics.mean(fps) if fps else 0, fps_min1s=min(fps) if fps else 0,
                      tap_ms=sorted(lat), taps=len(r['taps']), tap_errors=r['tapErrors'])
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('ns', nargs='+', type=int)
    ap.add_argument('--app', required=True)
    ap.add_argument('--agent', required=True)
    ap.add_argument('--animation', default='small')
    ap.add_argument('--devtype', default=DEVTYPE)
    ap.add_argument('--rate', type=float, default=2, help='taps per second per phone')
    ap.add_argument('--seconds', type=float, default=20)
    ap.add_argument('--settle', type=float, default=240)
    ap.add_argument('--load-limit', type=float, default=3)
    ap.add_argument('--load-wait', type=float, default=900)
    o = ap.parse_args()
    bundle = plistlib.load(open(Path(o.app) / 'Info.plist', 'rb'))['CFBundleIdentifier']
    run = time.strftime('%Y%m%d-%H%M%S')
    out = S.OUT / 'density' / run
    out.mkdir(parents=True, exist_ok=True)
    host = S.host_info()
    print('run dir', out, flush=True)
    S.cleanup_ledger()
    env_launch = dict(S.ENV, SIMCTL_CHILD_DYLD_INSERT_LIBRARIES=str(Path(o.agent).resolve()),
                      SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION=o.animation)
    for n in o.ns:
        created = []
        try:
            waited = S.wait_for_quiet(o.load_limit, o.load_wait, lambda m: print(m, flush=True))
            mem0 = S.host_mem()
            for i in range(n):
                u = S.simctl('create', f'fbbase-dens-{run}-{n}-{i}', o.devtype, S.RUNTIME)
                created.append(u)
                with open(S.LEDGER, 'a') as f:
                    f.write(u + '\n')
            boot = {}
            def boot1(u):
                t = time.monotonic()
                S.simctl('boot', u)
                S.simctl('bootstatus', u, '-b', timeout=1500)
                boot[u] = time.monotonic() - t
            ths = [threading.Thread(target=boot1, args=(u,)) for u in created]
            for t in ths:
                t.start()
            for t in ths:
                t.join()
            booted = [u for u in created if u in boot]
            launched = []
            for u in booted:
                S.simctl('install', u, o.app, timeout=900)
                r = subprocess.run(['xcrun', 'simctl', 'launch', u, bundle], env=env_launch, capture_output=True, text=True, timeout=900)
                if r.returncode == 0:
                    launched.append(u)
            t = time.monotonic()
            time.sleep(10)  # the agent starts the animation 3 s after launch
            while os.getloadavg()[0] >= max(o.load_limit, 4 * n) and time.monotonic() - t < o.settle:
                time.sleep(10)
            settled = time.monotonic() - t
            mem1 = S.host_mem()
            sm = S.Sampler(launched)
            sm.start()
            tp = out / f'n{n}-frames.json'
            r = subprocess.run([str(S.SIMBENCH), '--udids', ','.join(launched), '--seconds', str(o.seconds), '--rate', str(o.rate), '--out', str(tp)],
                               env=S.ENV, capture_output=True, text=True, timeout=o.seconds + 300)
            usage = sm.finish()
            if r.returncode:
                raise RuntimeError('simbench: ' + r.stderr[-500:])
            per = analyse(json.loads(tp.read_text()))
            fps = [per[u]['fps_mean'] for u in launched]
            lat = [x for u in launched for x in per[u]['tap_ms']]
            med = statistics.median(fps) if fps else 0
            row = dict(n=n, booted=len(booted), launched=len(launched), host=host, waited_for_load_s=waited, settled_s=settled,
                       boot_s_median=round(statistics.median(boot.values()), 1) if boot else None, boot_s=boot,
                       fps_median=round(med, 1), fps_min=round(min(fps), 1) if fps else 0,
                       tap_ms_p50=pct(lat, 0.5), tap_ms_p99=pct(lat, 0.99),
                       host_mem_used_gb_before=round(mem0 / 2**30, 2), host_mem_used_gb_running=round(mem1 / 2**30, 2),
                       host_mem_per_phone_gb=round((mem1 - mem0) / 2**30 / max(1, len(launched)), 2),
                       usage=usage, load_after=os.getloadavg(),
                       holds_60=len(launched) == n and med >= 0.98 * 60, holds_30=len(launched) == n and med >= 0.98 * 30)
            (out / f'n{n}.json').write_text(json.dumps(row, indent=1))
            print(f'N={n} booted={len(booted)} launched={len(launched)} boot={row["boot_s_median"]}s fps median/min={row["fps_median"]}/{row["fps_min"]} '
                  f'tap p50/p99={row["tap_ms_p50"]}/{row["tap_ms_p99"]} mem/phone={row["host_mem_per_phone_gb"]}GB used={row["host_mem_used_gb_running"]}GB '
                  f'holds60={row["holds_60"]} holds30={row["holds_30"]}', flush=True)
            if not row['holds_30']:
                break
        finally:
            for u in created:
                S.simctl('shutdown', u, check=False)
                S.simctl('delete', u, check=False)
    S.cleanup_ledger()


if __name__ == '__main__':
    main()
