#!/usr/bin/env python3
"""Density through sabled: how many real SandboxDemo phones one box holds at
60 fps when every launch goes through the daemon (and so the fork server).
Runs on a lab box next to sizes_remote.py, with the same workload: every app
runs the compositor test animation (small) and is tapped twice a second.

  sabled_density.py [--n 32,48,64,80,96] [--settle 20] [--seconds 30] [--trap direct]

For each N: a fresh daemon (own SABLE_HOME, SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION
in its environment, so the template and every app get it), the runtime
imported by reference, N phones with SandboxDemo installed (one shared
bundle, so one template), launched over HTTP in batches of vCPUs/4. After
settling, each phone is tapped twice a second at the + button (POST /tap with
settle: false, which reports the first frame after touch-down and, for the
small SandboxDemo workload, the first frame showing that touch-down's token) while presented frames are counted from GET /v1/devices at the
start and end of the window. Prints one JSON line per N: phones up, fps
median / p5 / min, tap-to-frame p50 / p99, host CPU, PSS/USS per app,
template memory. The response p99 uses all requests started in the window.
A missing response ranks after every observed value; null means the rank
fell among misses. --tap-samples saves the FIFO sequence and frame numbers.
The largest N at 60 fps needs 90% of
phones up and the median phone at 98% of 60 (58.8 fps), as bar_remote.py
counts it.
"""
import argparse
import http.client
import json
import math
import os
import resource
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from collections import Counter
from concurrent.futures import ThreadPoolExecutor

TAP = (251, 449)  # SandboxDemo's + button (bar_remote.APPS)


def cpu_times():
    v = [int(x) for x in open('/proc/stat').readline().split()[1:]]
    return sum(v), v[3] + v[4]


def smaps(pid):
    out = {}
    try:
        for line in open(f'/proc/{pid}/smaps_rollup'):
            p = line.split()
            if len(p) >= 3 and p[2] == 'kB':
                out[p[0].rstrip(':')] = int(p[1])
    except OSError:
        return None
    return {'pss': out.get('Pss', 0) / 1024, 'uss': (out.get('Private_Clean', 0) + out.get('Private_Dirty', 0)) / 1024,
            'dirty': out.get('Private_Dirty', 0) / 1024}


def pct(v, q):
    v = sorted(v)
    return round(v[min(len(v) - 1, int(q * len(v)))], 1) if v else None


class Daemon:
    def __init__(self, a, env):
        self.home = tempfile.mkdtemp(prefix='sdn-', dir='/tmp')
        self.env = {**os.environ, 'SABLE_HOME': self.home, 'SABLE_QUIET': '1', **env}
        self.proc = subprocess.Popen([a.sable, 'daemon', '--listen', os.getenv('SABLE_BENCH_ADDR', '127.0.0.1:0')], env=self.env,
                                     stdout=subprocess.DEVNULL, stderr=open(os.path.join(self.home, 'daemon.err'), 'w'))
        t0 = time.time()
        self.addr = None
        while not self.addr:
            try:
                self.addr = json.load(open(os.path.join(self.home, 'sabled.json')))['addr']
            except (OSError, ValueError, KeyError):
                if time.time() - t0 > 30:
                    raise SystemExit('daemon did not start')
                time.sleep(0.05)
        tok = os.path.join(self.home, 'token')
        self.token = open(tok).read().strip() if os.path.exists(tok) else None

    def http(self, method, path, body=None, timeout=600):
        req = urllib.request.Request(f'http://{self.addr}{path}', method=method,
                                     data=json.dumps(body).encode() if body is not None else None,
                                     headers={'Content-Type': 'application/json',
                                              **({'Authorization': f'Bearer {self.token}'} if self.token else {})})
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return json.loads(r.read() or b'null')

    def phones(self):
        p = self.http('GET', '/v1/devices')
        return p.get('devices', p) if isinstance(p, dict) else p

    def stop(self):
        try:
            self.http('POST', '/v1/shutdown', timeout=30)
        except Exception:
            pass
        time.sleep(1)
        self.proc.kill()
        self.proc.wait()
        for p in os.listdir('/proc'):  # templates outlive the daemon
            if p.isdigit():
                try:
                    argv = open(f'/proc/{p}/cmdline', 'rb').read()
                except OSError:
                    continue
                if self.home.encode() in argv:
                    try:
                        os.kill(int(p), 9)
                    except OSError:
                        pass
        shutil.rmtree(self.home, ignore_errors=True)


def templates(home):
    out = []
    for p in os.listdir('/proc'):
        if not p.isdigit():
            continue
        try:
            argv = open(f'/proc/{p}/cmdline', 'rb').read()
            ppid = int(open(f'/proc/{p}/stat').read().rsplit(')', 1)[1].split()[1])
            pargv = open(f'/proc/{ppid}/cmdline', 'rb').read()
        except (OSError, ValueError):
            continue
        if b'--zygote-serve' in argv and b'--zygote-serve' not in pargv and home.encode() in argv:
            out.append(int(p))
    return out


def run(a, n):
    env = {'SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION': a.animation}
    enabled = "1" if a.tap_response else "0"
    env.update(SABLE_BENCH_TAP_RESPONSE=enabled, SIMCTL_CHILD_SABLE_AGENT_TEST_TAP_RESPONSE=enabled)
    if a.trap:
        env['SABLE_TRAP'] = a.trap
    if a.plain:
        env['SABLE_ZYGOTE'] = '0'
    time.sleep(3)
    d = Daemon(a, env)
    try:
        try:
            rt = d.http('POST', '/v1/runtimes/import', {
                'path': f'{a.apple}/runtime/RuntimeRoot', 'reference': True,
                'agent': f'{a.apple}/agent/libSableAgent.dylib',
                'device_type': f'{a.apple}/devicetypes/iPhone 18 Pro.simdevicetype', 'accept_apple_license': True})
        except urllib.error.HTTPError as e:
            raise RuntimeError(e.read().decode(errors='replace')) from e
        devs = [d.http('POST', '/v1/devices', {'name': f'p{i}', 'runtime': rt['id']})['id'] for i in range(n)]
        app = f'{a.apple}/apps/{a.app}.app'
        bundle = 'dev.sandbox.demo' if a.app == 'SandboxDemo' else None
        for dev in devs:
            bundle = d.http('POST', f'/v1/devices/{dev}/apps', {'path': app}).get('bundle_id', bundle)
        time.sleep(5)  # install's template prewarm
        batch = a.batch or max(1, (os.cpu_count() or 4) // 4)
        failed = {}
        t0 = time.monotonic()

        def launch(dev):
            try:
                d.http('POST', f'/v1/devices/{dev}/apps/{bundle}/launch')
            except urllib.error.HTTPError as e:
                failed[dev] = e.read().decode(errors='replace')[:300]
            except Exception as e:
                failed[dev] = str(e)[:300]
        for i in range(0, n, batch):
            with ThreadPoolExecutor(batch) as ex:
                list(ex.map(launch, devs[i:i + batch]))
        all_up = time.monotonic() - t0
        time.sleep(a.settle)
        stop, measuring, lat = threading.Event(), threading.Event(), []

        samples = []

        def tapper(dev):
            nxt = time.monotonic()
            while not stop.is_set():
                measured = measuring.is_set()
                try:
                    r = d.http('POST', f'/v1/devices/{dev}/tap', {'x': TAP[0], 'y': TAP[1], 'settle': False}, timeout=10)
                    if measuring.is_set() and r.get('latency_ms') is not None:
                        lat.append(r['latency_ms'])
                    if measured and a.tap_response:
                        mark = r.get('tap_response') or {'missing': 'no_measurement'}
                        samples.append(dict(mark, phone=dev, n=n, next_ms=r.get('latency_ms')))
                except (OSError, ValueError, http.client.HTTPException) as e:
                    if measured and a.tap_response:
                        samples.append(dict(phone=dev, n=n, missing=type(e).__name__))
                nxt += 1 / a.taps
                stop.wait(max(0, nxt - time.monotonic()))
        live = [dev for dev in devs if dev not in failed]
        ths = [threading.Thread(target=tapper, args=(dev,), daemon=True) for dev in live]
        [t.start() for t in ths]
        time.sleep(2)
        f0 = {p['id']: (p.get('app') or {}).get('frames', 0) for p in d.phones()}
        c0, i0, w0 = *cpu_times(), time.monotonic()
        measuring.set()
        time.sleep(a.seconds)
        measuring.clear()
        ph = d.phones()
        f1 = {p['id']: (p.get('app') or {}).get('frames', 0) for p in ph}
        c1, i1, w1 = *cpu_times(), time.monotonic()
        stop.set()
        [t.join() for t in ths]
        fps = [(f1.get(dev, 0) - f0.get(dev, 0)) / (w1 - w0) for dev in devs]
        running = [p for p in ph if p['id'] in devs and (p.get('app') or {}).get('running')]
        mem = [m for m in (smaps((p.get('app') or {}).get('pid')) for p in running) if m]
        tm = [m for m in (smaps(p) for p in templates(d.home)) if m]
        up = sum(1 for f in fps if f > 1)
        row = {
            'n': n, 'launch_failed': len(failed), 'running': len(running), 'up': up, 'all_up_s': round(all_up, 1),
            'fps_median': round(statistics.median(fps), 1), 'fps_p5': pct(fps, 0.05), 'fps_min': round(min(fps), 1),
            'tap_ms_p50': pct(lat, 0.5), 'tap_ms_p99': pct(lat, 0.99), 'taps': len(lat),
            'host_cpu_pct': round(100 * (1 - (i1 - i0) / max(1, c1 - c0)), 1),
            'pss_mb_median': round(statistics.median(m['pss'] for m in mem), 1) if mem else None,
            'uss_mb_median': round(statistics.median(m['uss'] for m in mem), 1) if mem else None,
            'templates': [{k: round(v, 1) for k, v in m.items()} for m in tm],
            'meets_60': up >= 0.9 * n and statistics.median(fps) >= 58.8,
            'failures': list(failed.values())[:3],
        }
        if a.tap_response:
            if a.tap_samples:
                with open(a.tap_samples, 'a') as out:
                    for mark in samples:
                        print(json.dumps(mark, separators=(',', ':')), file=out)
            observed = sorted(m['latency_ms'] for m in samples if 'latency_ms' in m)
            def response_pct(count, q):
                rank = math.ceil(count * q)
                return observed[rank - 1] if 0 < rank <= len(observed) else None
            p99 = response_pct(len(samples), .99)  # missing responses rank above the 250 ms deadline
            row.update(tap_attempts=len(samples), tap_matched=len(observed),
                       tap_missing=len(samples) - len(observed),
                       tap_missing_reasons=dict(Counter(m['missing'] for m in samples if 'missing' in m)),
                       response_ms_p50=response_pct(len(samples), .5), response_ms_p99=p99,
                       matched_response_ms_p99=response_pct(len(observed), .99),
                       meets_tap_bar=up == n and len({m['phone'] for m in samples}) == n
                           and p99 is not None and p99 < 16)
        return row
    finally:
        d.stop()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--n', default='32,48,64,80,96')
    ap.add_argument('--app', default='SandboxDemo')
    ap.add_argument('--animation', default='small')
    ap.add_argument('--taps', type=float, default=2)
    ap.add_argument('--batch', type=int, default=0)
    ap.add_argument('--settle', type=float, default=20)
    ap.add_argument('--seconds', type=float, default=30)
    ap.add_argument('--trap', help='SABLE_TRAP for the daemon (signal, direct; default: the engine default)')
    ap.add_argument('--tap-response', action=argparse.BooleanOptionalAction, default=None,
                    help='measure the visible touch-down token in the small SandboxDemo animation')
    ap.add_argument('--tap-samples', help='append one JSON line per attempted tap (request starts in window)')
    ap.add_argument('--plain', action='store_true', help='SABLE_ZYGOTE=0: no fork server')
    ap.add_argument('--stop-below', type=float, default=50, help='stop stepping once the median falls under this fps')
    ap.add_argument('--sable', default='/lab/target/release/sable')
    ap.add_argument('--apple', default='/lab/apple')
    a = ap.parse_args()
    if a.tap_response is None:
        a.tap_response = (a.app, a.animation) == ('SandboxDemo', 'small')
    if a.tap_response and (a.app, a.animation) != ('SandboxDemo', 'small'):
        ap.error('use --no-tap-response for other workloads')
    _, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, (hard, hard))
    best = 0
    for n in [int(x) for x in a.n.split(',')]:
        row = run(a, n)
        print(json.dumps(row), flush=True)
        if row['meets_60']:
            best = max(best, n)
        if row['fps_median'] < a.stop_below:
            break
    print(json.dumps({'max_n_at_60fps': best, 'vcpus': os.cpu_count(), 'trap': a.trap or 'default',
                      'zygote': not a.plain}), flush=True)


if __name__ == '__main__':
    main()
