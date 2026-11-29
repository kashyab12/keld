#!/usr/bin/env python3
"""Baseline A: FirstFrame on N of Apple's iOS Simulators on this Mac.

For each N: create N fresh iPhone 17 Pro simulators (named fbbase-<run>-<i>, recorded in a ledger),
boot them headless (Simulator.app stays closed), install and launch FirstFrame, then run simbench:
  throughput phase: every copy tapped at --rate taps/s at random x for --seconds; per copy we count
    frames (screen IOSurface seed changes) and colour-change frames per second, in 1 s windows;
  latency phase: every copy tapped at --lat-rate taps/s at random x; tap-to-frame latency for each tap
    that changes the colour = first frame after the tap's HID send whose centre pixel shows that colour.
CPU and RSS per copy (the simulator's launchd_sim process tree, the app alone) are sampled with ps
every second during the throughput phase; host CPU from iostat, host memory from vm_stat.
Every simulator this script created is shut down and deleted at the end, also on error.
"""
import argparse, json, os, platform, random, re, signal, statistics, subprocess, sys, threading, time
from pathlib import Path

DEV = '/Applications/Xcode.app/Contents/Developer'
ENV = dict(os.environ, DEVELOPER_DIR=DEV)
OUT = Path(os.environ['MAKO_THREAD_DATA_DIR']) / 'baselines'
# Builds (FirstFrame.app, simbench) live in scratch, results in the data folder.
BUILD = Path(os.environ.get('SIM_BUILD_DIR') or Path(os.environ.get('MAKO_THREAD_SCRATCH_DIR', OUT)) / 'baselines')
APP = BUILD / 'build' / 'FirstFrame.app'
SIMBENCH = BUILD / 'bin' / 'simbench'
LEDGER = OUT / 'created-simulators.txt'
BUNDLE = 'dev.sable.FirstFrame'
DEVTYPE = 'com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro'
RUNTIME = 'com.apple.CoreSimulator.SimRuntime.iOS-27-2'


def simctl(*a, check=True, timeout=300):
    r = subprocess.run(['xcrun', 'simctl', *a], env=ENV, capture_output=True, text=True, timeout=timeout)
    if check and r.returncode:
        raise RuntimeError(f'simctl {a}: {r.stderr.strip()}')
    return r.stdout.strip()


def cputime(s):  # ps time: [[dd-]hh:]mm:ss.cc
    d = 0
    if '-' in s:
        dd, s = s.split('-'); d = int(dd) * 86400
    parts = [float(p) for p in s.split(':')]
    while len(parts) < 3: parts.insert(0, 0)
    return d + parts[0] * 3600 + parts[1] * 60 + parts[2]


def ps_table():
    out = subprocess.run(['ps', '-A', '-o', 'pid=,ppid=,time=,rss=,command='], capture_output=True, text=True).stdout
    rows = {}
    for line in out.splitlines():
        f = line.split(None, 4)
        if len(f) == 5:
            rows[int(f[0])] = (int(f[1]), cputime(f[2]), int(f[3]) * 1024, f[4])
    return rows


def tree(rows, udid):
    roots = [p for p, r in rows.items() if 'launchd_sim' in r[3] and udid in r[3]]
    kids = {}
    for p, r in rows.items(): kids.setdefault(r[0], []).append(p)
    seen, stack = set(), list(roots)
    while stack:
        p = stack.pop()
        if p in seen: continue
        seen.add(p); stack += kids.get(p, [])
    return seen


def footprints():
    """phys_footprint per pid (top's MEM column), which doesn't double-count shared pages like RSS."""
    out = subprocess.run(['top', '-l', '1', '-stats', 'pid,mem', '-n', '5000'], capture_output=True, text=True).stdout
    mult = dict(B=1, K=2**10, M=2**20, G=2**30)
    fp = {}
    for line in out.splitlines():
        m = re.match(r'\s*(\d+)\s+([\d.]+)([BKMG])', line)
        if m: fp[int(m.group(1))] = float(m.group(2)) * mult[m.group(3)]
    return fp


def host_mem():
    out = subprocess.run(['vm_stat'], capture_output=True, text=True).stdout
    page = int(re.search(r'page size of (\d+)', out).group(1))
    v = {k.strip(): int(n) for k, n in re.findall(r'^(.+?):\s+(\d+)\.', out, re.M)}
    used = v['Pages active'] + v['Pages wired down'] + v['Pages occupied by compressor']
    return used * page


class Sampler(threading.Thread):
    def __init__(self, udids):
        super().__init__(daemon=True); self.udids = udids; self.stop = threading.Event(); self.samples = []
        self.iostat = subprocess.Popen(['iostat', '-w', '1', '-n', '0'], stdout=subprocess.PIPE, text=True)
        self.cpu_idle = []
        threading.Thread(target=self._io, daemon=True).start()

    def _io(self):
        for line in self.iostat.stdout:
            f = line.split()
            if len(f) >= 6 and f[0].replace('.', '').isdigit():
                us, sy, idle = map(float, f[-6:-3]) if len(f) >= 6 else (0, 0, 0)
                self.cpu_idle.append((time.time(), us, sy, idle))

    def sample(self, with_fp):
        t = time.monotonic(); rows = ps_table(); per = {}
        fp = footprints() if with_fp else None
        for u in self.udids:
            pids = tree(rows, u)
            app = [p for p in pids if rows[p][3].split()[0].endswith('/FirstFrame')]
            per[u] = dict(cpu=sum(rows[p][1] for p in pids), rss=sum(rows[p][2] for p in pids), n=len(pids),
                          app_cpu=sum(rows[p][1] for p in app), app_rss=sum(rows[p][2] for p in app),
                          fp=sum(fp.get(p, 0) for p in pids) if fp else None, app_fp=sum(fp.get(p, 0) for p in app) if fp else None)
        shared = [p for p, r in rows.items() if 'CoreSimulatorService' in r[3] or r[3].split()[0].endswith('/simbench')]
        per['_shared'] = dict(cpu=sum(rows[p][1] for p in shared), rss=sum(rows[p][2] for p in shared))
        self.samples.append((t, per, host_mem()))

    def run(self):
        # Under a heavy load one ps+top pass can take many seconds; finish() always adds a last sample,
        # so CPU% is cumulative CPU time over wall time between the first and last sample.
        self.sample(True)
        while not self.stop.wait(1.0):
            self.sample(len(self.samples) % 4 == 1)

    def finish(self):
        self.stop.set(); self.join(); self.sample(True); self.iostat.terminate()
        s = self.samples
        if len(s) < 2: return {}
        (t0, a, _), (t1, b, _) = s[0], s[-1]
        dt = t1 - t0; res = {}
        for u in self.udids + ['_shared']:
            res[u] = dict(cpu_pct=100 * (b[u]['cpu'] - a[u]['cpu']) / dt, rss_mb=statistics.mean(x[1][u]['rss'] for x in s) / 2**20)
            if u != '_shared':
                res[u].update(app_cpu_pct=100 * (b[u]['app_cpu'] - a[u]['app_cpu']) / dt,
                              app_rss_mb=statistics.mean(x[1][u]['app_rss'] for x in s) / 2**20, procs=b[u]['n'])
                f = [x[1][u]['fp'] for x in s if x[1][u]['fp'] is not None]
                af = [x[1][u]['app_fp'] for x in s if x[1][u]['app_fp'] is not None]
                res[u].update(footprint_mb=statistics.mean(f) / 2**20 if f else None, app_footprint_mb=statistics.mean(af) / 2**20 if af else None)
        io = self.cpu_idle[1:]  # first iostat line is since boot
        res['_host'] = dict(cpu_busy_pct=100 - statistics.mean(x[3] for x in io) if io else None,
                            mem_used_gb=statistics.mean(x[2] for x in s) / 2**30)
        return res


def windows(times, t0, t1):
    n = int((t1 - t0) // 1e9)
    c = [0] * n
    for t in times:
        k = int((t - t0) // 1e9)
        if 0 <= k < n: c[k] += 1
    return c


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100 * len(xs)))] if xs else None


def throughput(d, warm=2):
    t0, t1 = d['start_ns'] + warm * 1e9, d['end_ns']
    out = {}
    for u, r in d.items():
        if not isinstance(r, dict): continue
        fr = r['frames']; prev = None; changes = []
        for t, c in fr:
            if c in 'BG' and c != prev and prev is not None: changes.append(t)
            prev = c
        taps = [t for t, _, _ in r['taps']]
        exp = [c for _, _, c in r['taps']]
        offered_changes = [r['taps'][i][0] for i in range(1, len(exp)) if exp[i] != exp[i - 1]]
        wf, wc, wt, wo = (windows(x, t0, t1) for x in ([t for t, _ in fr], changes, taps, offered_changes))
        out[u] = dict(frames_fps=statistics.mean(wf), change_fps=statistics.mean(wc), change_fps_min1s=min(wc),
                      change_fps_p10=pct(wc, 10), taps_per_s=statistics.mean(wt), offered_change_per_s=statistics.mean(wo),
                      tap_errors=r['tapErrors'], unknown_color_frames=sum(1 for _, c in fr if c == '?'))
    return out


def latency(d, warm=1):
    t0 = d['start_ns'] + warm * 1e9
    out = {}
    for u, r in d.items():
        if not isinstance(r, dict): continue
        fr = r['frames']; taps = r['taps']; lat = []; missed = 0
        for i in range(1, len(taps)):
            t, _, c = taps[i]
            if t < t0 or c == taps[i - 1][2]: continue
            nxt = next((x[0] for x in taps[i + 1:] if x[2] != c), None)
            f = next((ft for ft, fc in fr if ft > t and fc == c and (nxt is None or ft < nxt + 1e9)), None)
            if f is None or (nxt is not None and f > nxt): missed += 1
            else: lat.append((f - t) / 1e6)
        out[u] = dict(n=len(lat), missed=missed, p50_ms=pct(lat, 50), p95_ms=pct(lat, 95), p99_ms=pct(lat, 99),
                      max_ms=max(lat) if lat else None, mean_ms=statistics.mean(lat) if lat else None)
    return out


def sysctl(k):
    return subprocess.run(['sysctl', '-n', k], capture_output=True, text=True).stdout.strip()


def host_info():
    hw = subprocess.run(['system_profiler', 'SPHardwareDataType'], capture_output=True, text=True).stdout
    chip = re.search(r'Chip: (.+)', hw); name = re.search(r'Model Name: (.+)', hw)
    return dict(model=sysctl('hw.model'), name=name.group(1) if name else None, chip=chip.group(1) if chip else None,
                cores=int(sysctl('hw.ncpu')), perf_cores=int(sysctl('hw.perflevel0.physicalcpu') or 0),
                eff_cores=int(sysctl('hw.perflevel1.physicalcpu') or 0), ram_gb=int(sysctl('hw.memsize')) / 2**30,
                macos=platform.mac_ver()[0])


def wait_for_quiet(limit, max_wait, log):
    """Fairness gate: the 1-minute load average must drop below `limit` within `max_wait` seconds."""
    t0 = time.monotonic()
    while True:
        l1 = os.getloadavg()[0]
        if l1 < limit: return time.monotonic() - t0
        if time.monotonic() - t0 > max_wait: return None
        log(f'  load {l1:.1f} >= {limit}: waiting ({time.monotonic() - t0:.0f}s of {max_wait}s)')
        time.sleep(15)


def cleanup_ledger():
    """Delete any simulator this script ever created (ledger) that still exists."""
    if not LEDGER.exists(): return
    have = simctl('list', 'devices', check=False)
    for u in set(LEDGER.read_text().split()):
        if u in have:
            simctl('shutdown', u, check=False); simctl('delete', u, check=False)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('ns', nargs='+', type=int)
    ap.add_argument('--rate', type=float, default=120)
    ap.add_argument('--seconds', type=float, default=20)
    ap.add_argument('--lat-rate', type=float, default=8)
    ap.add_argument('--lat-seconds', type=float, default=12)
    ap.add_argument('--load-limit', type=float, default=8)
    ap.add_argument('--load-wait', type=float, default=1200)
    ap.add_argument('--fps-target', type=float, default=30)
    ap.add_argument('--step', type=int, default=2, help='after the listed Ns, keep adding this many while it holds')
    ap.add_argument('--max-n', type=int, default=32)
    ap.add_argument('--settle', type=float, default=240)
    ap.add_argument('--launch-timeout', type=float, default=900)
    o = ap.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    signal.signal(signal.SIGHUP, lambda *_: sys.exit(129))
    host = host_info()
    run = time.strftime('%Y%m%d-%H%M%S')
    rundir = OUT / 'sim' / run; rundir.mkdir(parents=True, exist_ok=True)
    print('run dir', rundir, flush=True)
    print('host', json.dumps(host), flush=True)
    log = lambda m: print(m, flush=True)
    results = []; status = 'complete'
    ns = list(o.ns)
    cleanup_ledger()
    while ns:
        n = ns.pop(0)
        created = []
        try:
            waited = wait_for_quiet(o.load_limit, o.load_wait, log)
            if waited is None:
                status = f'not fairly measurable: 1-min load stayed >= {o.load_limit} for {o.load_wait:.0f}s before N={n}'
                log(status); break
            mem0 = host_mem(); load0 = os.getloadavg()
            for i in range(n):
                u = simctl('create', f'fbbase-{run}-{n}-{i}', DEVTYPE, RUNTIME)
                created.append(u)
                with open(LEDGER, 'a') as f: f.write(u + '\n')
            boot = {}
            def boot1(u):
                t = time.monotonic(); simctl('boot', u); simctl('bootstatus', u, '-b', timeout=900); boot[u] = time.monotonic() - t
            ths = [threading.Thread(target=boot1, args=(u,)) for u in created]
            for t in ths: t.start()
            for t in ths: t.join()
            for u in created:
                if u not in boot: raise RuntimeError(f'{u} did not boot')
                simctl('install', u, str(APP), timeout=o.launch_timeout)
                simctl('launch', u, BUNDLE, timeout=o.launch_timeout)
            # Settle: fresh simulators keep the host busy for minutes after boot (widgets, indexing).
            # Wait until the 1-min load is below max(limit, 4 per copy), at most --settle seconds.
            t = time.monotonic(); time.sleep(5)
            while os.getloadavg()[0] >= max(o.load_limit, 4 * n) and time.monotonic() - t < o.settle:
                time.sleep(10)
            settled = time.monotonic() - t; load_start = os.getloadavg()
            mem1 = host_mem()
            sm = Sampler(created); sm.start()
            tp = rundir / f'n{n}-throughput.json'
            r = subprocess.run([str(SIMBENCH), '--udids', ','.join(created), '--seconds', str(o.seconds),
                                '--rate', str(o.rate), '--out', str(tp)], env=ENV, capture_output=True, text=True, timeout=o.seconds + 120)
            res = sm.finish()
            if r.returncode: raise RuntimeError('simbench: ' + r.stderr)
            th = throughput(json.loads(tp.read_text()))
            lp = rundir / f'n{n}-latency.json'
            r = subprocess.run([str(SIMBENCH), '--udids', ','.join(created), '--seconds', str(o.lat_seconds),
                                '--rate', str(o.lat_rate), '--out', str(lp)], env=ENV, capture_output=True, text=True, timeout=o.lat_seconds + 120)
            if r.returncode: raise RuntimeError('simbench: ' + r.stderr)
            la = latency(json.loads(lp.read_text()))
            ff = [th[u]['frames_fps'] for u in created]
            holds = min(ff) >= o.fps_target
            row = dict(n=n, host=host, holds_target=holds, fps_target=o.fps_target, waited_for_load_s=waited, load_before=load0, settled_s=settled, load_at_measure=load_start, load_after=os.getloadavg(), host_mem_used_gb_before=mem0 / 2**30,
                       host_mem_used_gb_running=mem1 / 2**30, boot_s=boot, throughput=th, latency=la, usage=res)
            results.append(row)
            (rundir / f'n{n}.json').write_text(json.dumps(row, indent=1))
            cf = [th[u]['change_fps'] for u in created]; fm = [th[u]['change_fps_min1s'] for u in created]
            l50 = [la[u]['p50_ms'] for u in created if la[u]['p50_ms']]; l95 = [la[u]['p95_ms'] for u in created if la[u]['p95_ms']]
            print(f"N={n} boot={max(boot.values()):.1f}s change_fps mean/min-copy={statistics.mean(cf):.1f}/{min(cf):.1f} "
                  f"worst 1s window={min(fm)} lat p50={statistics.median(l50) if l50 else None} p95max={max(l95) if l95 else None} "
                  f"fps mean/min-copy={statistics.mean(th[u]['frames_fps'] for u in created):.1f}/{min(th[u]['frames_fps'] for u in created):.1f} "
                  f"cpu/copy={statistics.mean(res[u]['cpu_pct'] for u in created):.0f}% fp/copy={statistics.mean(res[u]['footprint_mb'] or 0 for u in created):.0f}MB "
                  f"host busy={res['_host']['cpu_busy_pct']:.0f}% memΔ={(mem1-mem0)/2**30:.1f}GB load={load0[0]:.1f}/{load_start[0]:.1f}/{row['load_after'][0]:.1f} "
                  f"holds {o.fps_target:.0f}fps={holds}", flush=True)
            if not holds:
                log(f'N={n} degraded below {o.fps_target} fps on its slowest copy: stopping'); ns = []
            elif not ns and n + o.step <= o.max_n:
                ns.append(n + o.step)
        except Exception as e:
            import traceback; traceback.print_exc()
            status = f'error at N={n}: {e!r}'; log(status); ns = []
        finally:
            for u in created:
                simctl('shutdown', u, check=False)
            for u in created:
                simctl('delete', u, check=False)
        cleanup_ledger()
    (rundir / 'summary.json').write_text(json.dumps(dict(status=status, host=host, rows=results), indent=1))
    left = [l for l in simctl('list', check=False).splitlines() if 'fbbase-' in l]
    log(f'status: {status}; fbbase simulators left: {len(left)}')


if __name__ == '__main__':
    main()
