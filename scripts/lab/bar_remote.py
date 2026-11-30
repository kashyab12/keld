#!/usr/bin/env python3
"""The docs/bar.md suite, run on a lab box (Linux arm64 server or the Linux VM on the Mac host).
`lab bar TARGET` copies this file there with the source and runs it; it prints one JSON object.

Per app (real, unmodified Simulator apps from /lab/apple/apps):
  cold launch   spawn `sable sim` to first presented frame, page cache dropped first (3 runs)
  warm launch   the same with the runtime already in the page cache (5 runs)
  pixels        the first settled frame vs the real Simulator's screenshot of the same app and
                device (/lab/apple/ref/APP.png, taken on the EC2 Mac), content rows only
  tap latency   touch-down to the next presented frame, p50 / p99 (40 taps, 4 per second)
  fps           presented frames per second while the app changes continuously (taps at 30/s on a
                control that redraws), and with --drag when the engine supports touch moves
  memory        RSS / PSS / USS from smaps_rollup after the app settles
Density (first app): N copies at once, each driven continuously; per-instance fps, tap p50/p99,
PSS/USS; max N whose median per-instance fps holds 30 and 60.
"""
import argparse
import json
import os
import re
import statistics
import struct
import subprocess
import sys
import threading
import time
import zlib

TICK = os.sysconf('SC_CLK_TCK')


def configure_phone_cpus():
    """Give direct launches sabled's default before the first zygote starts."""
    # A launch's SABLE_CPUS wins. sabled accepts a positive u32 for its default.
    default = os.environ.get('SABLE_PHONE_CPUS', '')
    digits = default.removeprefix('+').lstrip('0')
    if not (re.fullmatch('[0-9]{1,10}', digits) and int(digits) <= 0xffffffff):
        default = '1'
    return os.environ.setdefault('SABLE_CPUS', default)


def cpu_s(pid):
    with open(f'/proc/{pid}/stat') as f:
        x = f.read().rsplit(')', 1)[1].split()
    return (int(x[11]) + int(x[12])) / TICK


def smaps(pid):
    out = {}
    try:
        with open(f'/proc/{pid}/smaps_rollup') as f:
            for line in f:
                p = line.split()
                if len(p) >= 3 and p[2] == 'kB':
                    out[p[0].rstrip(':')] = int(p[1])
    except OSError:
        return {}
    return {'rss_mb': round(out.get('Rss', 0) / 1024, 1), 'pss_mb': round(out.get('Pss', 0) / 1024, 1),
            'uss_mb': round((out.get('Private_Clean', 0) + out.get('Private_Dirty', 0)) / 1024, 1),
            'private_dirty_mb': round(out.get('Private_Dirty', 0) / 1024, 1)}


def meminfo():
    d = {}
    with open('/proc/meminfo') as f:
        for line in f:
            k, v = line.split(':')
            d[k] = int(v.split()[0])
    return d


def pct(v, q):
    v = sorted(v)
    return round(v[min(len(v) - 1, int(q * len(v)))], 1) if v else None


class App:
    """One `sable sim` instance with its own frame ring and input FIFO."""

    def __init__(self, a, app, work, i, env_extra=None, prefix=None):
        self.dir = os.path.join(work, f'{os.path.basename(app)}-{i}')
        os.makedirs(self.dir, exist_ok=True)
        self.ring, self.notify, self.input = (os.path.join(self.dir, n) for n in ('ring', 'notify', 'input'))
        for p in (self.notify, self.input):
            if os.path.exists(p):
                os.unlink(p)
            os.mkfifo(p)
        exe = os.path.join(app, plist_exe(app))
        env = dict(os.environ, SABLE_SIM_CACHE=a.cache, SABLE_EXIT_AFTER=str(a.exit_after),
                   SABLE_SIM_HOME=os.path.join(self.dir, 'home'), **(env_extra or {}))
        # Sable's own host libraries unless --host-libs names others (docs/libsystem.md)
        env.pop('SABLE_SIM_HOST_LIBS', None)
        if a.hostlib:
            env['SABLE_SIM_HOST_LIBS'] = a.hostlib
        self.pidfile = None
        if getattr(a, 'zygote', None):  # through the fork server, as sabled launches by default
            self.pidfile = os.path.join(self.dir, 'app.pid')
            env['SABLE_ZYGOTE_PIDFILE'] = self.pidfile
        cmd = [a.sable, 'sim', *(['--zygote', a.zygote] if getattr(a, 'zygote', None) else []), '--root', a.root, '--device-type', a.device_type, '--agent', a.agent,
               '--frame-ring', self.ring, '--frame-notify', self.notify, '--frame-slots', '2', '--input', self.input, exe]
        self.log = open(os.path.join(self.dir, 'log.txt'), 'w')
        self.lock = threading.Lock()
        self.frames, self.frame_times, self.taps = 0, [], []
        self.first = None
        self.t0 = time.monotonic()
        self.proc = subprocess.Popen((prefix or []) + cmd, env=env, stdout=self.log, stderr=subprocess.STDOUT)
        self.fd = None
        threading.Thread(target=self._frames, daemon=True).start()
        threading.Thread(target=self._open, daemon=True).start()

    def _open(self):
        self.fd = os.open(self.input, os.O_WRONLY)

    def _frames(self):
        with open(self.notify) as f:
            for _ in f:
                now = time.monotonic()
                with self.lock:
                    self.frames += 1
                    self.frame_times.append(now)
                    if self.first is None:
                        self.first = now - self.t0

    @property
    def apid(self):
        """The process running the app: the forked child with --zygote, else sable sim itself."""
        if self.pidfile:
            try:
                return int(open(self.pidfile).read().split()[0])
            except (OSError, ValueError, IndexError):
                pass
        return self.proc.pid

    def send(self, **ev):
        if self.fd is not None:
            try:
                os.write(self.fd, (json.dumps(ev) + '\n').encode())
            except OSError:  # the app exited (crash): stop sending, the caller counts it
                self.fd = None

    def tap(self, x, y, hold=0.03):
        self.taps.append(time.monotonic())
        self.send(type='touch', phase='began', x=x, y=y)
        time.sleep(hold)
        self.send(type='touch', phase='ended', x=x, y=y)

    def latencies(self, since=0):
        out = []
        with self.lock:
            ft = list(self.frame_times)
        for t in self.taps:
            if t < since:
                continue
            after = [f for f in ft if f > t]
            if after:
                out.append(1000 * (after[0] - t))
        return out

    def frames_between(self, t0, t1):
        with self.lock:
            return sum(1 for f in self.frame_times if t0 <= f < t1)

    def png(self, path):
        d = open(self.ring, 'rb').read()
        _v, w, h, stride, slots = struct.unpack_from('<5I', d, 8)
        best = max(range(slots), key=lambda k: struct.unpack_from('<Q', d, 64 + 8 * k)[0])
        at = 4096 + best * stride * h
        px = d[at:at + stride * h]
        rows = []
        for y in range(h):
            r = bytearray(px[y * stride:y * stride + w * 4])
            r[0::4], r[2::4] = r[2::4], r[0::4]
            rows.append(b'\0' + bytes(r))
        def chunk(t, b):
            c = struct.pack('>I', len(b)) + t + b
            return c + struct.pack('>I', zlib.crc32(t + b) & 0xffffffff)
        open(path, 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
                               + chunk(b'IDAT', zlib.compress(b''.join(rows), 6)) + chunk(b'IEND', b''))
        return w, h

    def stop(self):
        self.send(type='quit')
        try:
            self.proc.wait(2)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()


def plist_exe(app):
    import plistlib
    with open(os.path.join(app, 'Info.plist'), 'rb') as f:
        return plistlib.load(f)['CFBundleExecutable']


def wait_first(apps, timeout):
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout:
        if all(x.first is not None or x.proc.poll() is not None for x in apps):
            break
        time.sleep(0.02)
    return [x for x in apps if x.first is not None]


def drop_caches():
    subprocess.run(['sudo', 'sh', '-c', 'sync; echo 3 > /proc/sys/vm/drop_caches'], check=False)


def launch_once(a, app, work, cold):
    if cold:
        drop_caches()
    x = App(a, app, work, 'launch')
    up = wait_first([x], a.launch_timeout)
    t = x.first if up else None
    tail = '' if up else open(x.log.name).read()[-600:]
    x.stop()
    return t, tail


def drive(apps, seconds, rate, point):
    """Continuous change: every app is tapped `rate` times a second on a control that redraws."""
    stop = time.monotonic() + seconds
    period = 1.0 / rate
    def run(x):
        nxt = time.monotonic()
        while nxt < stop:
            x.tap(*point, hold=min(0.03, period / 2))
            nxt += period
            time.sleep(max(0, nxt - time.monotonic()))
    th = [threading.Thread(target=run, args=(x,)) for x in apps]
    for t in th:
        t.start()
    for t in th:
        t.join()


def png_diff(a, b, rows):
    from PIL import Image
    import numpy as np
    A = np.asarray(Image.open(a).convert('RGB'), dtype=np.int16)
    B = np.asarray(Image.open(b).convert('RGB'), dtype=np.int16)
    if A.shape != B.shape:
        return {'error': f'size {A.shape[1]}x{A.shape[0]} vs {B.shape[1]}x{B.shape[0]}'}
    y0, y1 = rows if rows else (0, A.shape[0])
    d = np.abs(A[y0:y1] - B[y0:y1]).max(axis=2)
    return {'rows': [int(y0), int(y1)], 'identical_pct': round(100 * float((d == 0).mean()), 4),
            'within8_pct': round(100 * float((d <= 8).mean()), 4), 'mean_abs': round(float(np.abs(A[y0:y1] - B[y0:y1]).mean()), 4)}


def measure_app(a, name, spec, work, out):
    app = os.path.join(a.apple, 'apps', name + '.app')
    r = {'app': name}
    if not os.path.isdir(app):
        return {'app': name, 'error': 'not on this box: ' + app}
    cold, warm, fail = [], [], None
    for _ in range(a.cold_runs):
        t, tail = launch_once(a, app, work, True)
        (cold.append(round(t, 3)) if t else None)
        fail = fail or (tail if t is None else None)
    for _ in range(a.warm_runs):
        t, tail = launch_once(a, app, work, False)
        (warm.append(round(t, 3)) if t else None)
        fail = fail or (tail if t is None else None)
    r['cold_launch_s'] = {'runs': cold, 'median': round(statistics.median(cold), 3) if cold else None}
    r['warm_launch_s'] = {'runs': warm, 'median': round(statistics.median(warm), 3) if warm else None, 'best': min(warm) if warm else None}
    if fail:
        r['launch_failure_tail'] = fail
    x = App(a, app, work, 'main')
    if not wait_first([x], a.launch_timeout):
        r['error'] = 'no first frame: ' + open(x.log.name).read()[-800:]
        x.stop()
        return r
    time.sleep(a.settle)
    r['frame_size'] = x.png(os.path.join(out, name + '.png'))
    ref = os.path.join(a.apple, 'ref', name + '.png')
    if os.path.exists(ref):
        r['pixels_vs_simulator'] = png_diff(os.path.join(out, name + '.png'), ref, spec.get('rows'))
    else:
        r['pixels_vs_simulator'] = {'error': 'no Simulator reference on this box (lab apps takes them on the Mac host)'}
    c0 = cpu_s(x.apid)
    time.sleep(5)
    r['idle_cpu_pct'] = round(100 * (cpu_s(x.apid) - c0) / 5, 2)
    r['memory'] = smaps(x.apid)
    if spec.get('tap'):
        t0 = time.monotonic()
        for _ in range(a.taps):
            x.tap(*spec['tap'])
            time.sleep(0.25)
        time.sleep(0.5)
        lat = x.latencies(t0)
        r['tap_to_frame_ms'] = {'n': len(lat), 'p50': pct(lat, 0.5), 'p99': pct(lat, 0.99), 'max': pct(lat, 1.0)}
        t0 = time.monotonic()
        c0 = cpu_s(x.apid)
        drive([x], a.fps_seconds, a.drive_rate, spec['tap'])
        t1 = time.monotonic()
        f = x.frames_between(t0, t1)
        r['fps_continuous'] = {'fps': round(f / (t1 - t0), 1), 'input_rate_hz': a.drive_rate, 'cpu_pct': round(100 * (cpu_s(x.apid) - c0) / (t1 - t0), 1)}
    x.stop()
    for kind in ('small', 'full'):
        y = App(a, app, work, 'anim-' + kind, {'SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION': kind})
        if wait_first([y], a.launch_timeout):
            time.sleep(a.settle)
            t0, c0 = time.monotonic(), cpu_s(y.apid)
            time.sleep(a.fps_seconds)
            t1 = time.monotonic()
            r[f'fps_animation_{kind}'] = {'fps': round(y.frames_between(t0, t1) / (t1 - t0), 1),
                                          'cpu_pct': round(100 * (cpu_s(y.apid) - c0) / (t1 - t0), 1)}
        y.stop()
    return r


def density(a, name, spec, work, ns):
    app = os.path.join(a.apple, 'apps', name + '.app')
    rows = []
    for n in ns:
        avail0 = meminfo()['MemAvailable']
        if n * 120 * 1024 > avail0:
            rows.append({'n': n, 'skipped': f'needs ~{n * 120} MB, {avail0 // 1024} MB available'})
            break
        t0 = time.monotonic()
        apps = [App(a, app, work, f'd{n}-{i}', {'SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION': a.density_animation}) for i in range(n)]
        up = wait_first(apps, a.launch_timeout + n * 2)
        all_up = time.monotonic() - t0
        time.sleep(a.settle)
        row = {'n': n, 'launched': len(up), 'all_first_frames_s': round(all_up, 2),
               'launch_s_median': round(statistics.median(x.first for x in up), 3) if up else None}
        if up:
            t1 = time.monotonic()
            c0 = {x: cpu_s(x.apid) for x in up}
            drive(up, a.fps_seconds, 2, spec['tap'])  # sparse taps on top of the animation, for latency
            t2 = time.monotonic()
            fps = [x.frames_between(t1, t2) / (t2 - t1) for x in up]
            lat = [v for x in up for v in x.latencies(t1)]
            mem = [smaps(x.apid) for x in up]
            row.update({'fps_median': round(statistics.median(fps), 1), 'fps_min': round(min(fps), 1),
                        'tap_ms_p50': pct(lat, 0.5), 'tap_ms_p99': pct(lat, 0.99),
                        'cpu_pct_per_app': round(statistics.median(100 * (cpu_s(x.apid) - c0[x]) / (t2 - t1) for x in up), 1),
                        'pss_mb_median': statistics.median(m.get('pss_mb', 0) for m in mem),
                        'uss_mb_median': statistics.median(m.get('uss_mb', 0) for m in mem),
                        'pss_mb_total': round(sum(m.get('pss_mb', 0) for m in mem), 1),
                        'mem_available_drop_mb': round((avail0 - meminfo()['MemAvailable']) / 1024, 1),
                        'loadavg': open('/proc/loadavg').read().split()[:3]})
        for x in apps:
            x.stop()
        rows.append(row)
        print(json.dumps(row), file=sys.stderr, flush=True)
        row['crashed'] = [os.path.basename(x.dir) + ': ' + (open(x.log.name).read().split('guest signal', 1)[1][:120] if 'guest signal' in open(x.log.name).read() else 'no first frame')
                          for x in apps if x.first is None]
        if len(up) < 0.9 * n:
            break
    def max_n(target):
        # a 60 Hz display measures 59.4-59.7; count 98% of the target, with at least 90% of copies up
        ok = [r['n'] for r in rows if r.get('launched', 0) >= 0.9 * r['n'] and (r.get('fps_median') or 0) >= 0.98 * target]
        return max(ok) if ok else 0
    return {'app': name, 'rows': rows, 'max_n_30fps': max_n(30), 'max_n_60fps': max_n(60)}


# Where each app redraws on a tap (points), and the rows compared with the Simulator
# (below the status bar, which the Simulator draws and Sable does not yet).
APPS = {
    'SandboxDemo': {'tap': [251, 449], 'rows': [162, 2373]},
    'UIKitTemplate': {'rows': [162, 2622]},
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--sable', default='/lab/target/release/sable')
    ap.add_argument('--apple', default='/lab/apple')
    ap.add_argument('--device', default='iPhone 18 Pro')
    ap.add_argument('--apps', default='SandboxDemo,UIKitTemplate')
    ap.add_argument('--corpus', default='', help='more app names under apple/apps (pixels and launch only)')
    ap.add_argument('--n', default='1,4,16,32,64')
    ap.add_argument('--out', default='/lab/out/bar')
    ap.add_argument('--cold-runs', type=int, default=3)
    ap.add_argument('--warm-runs', type=int, default=5)
    ap.add_argument('--taps', type=int, default=40)
    ap.add_argument('--drive-rate', type=float, default=30)
    ap.add_argument('--fps-seconds', type=float, default=10)
    ap.add_argument('--settle', type=float, default=3)
    ap.add_argument('--launch-timeout', type=float, default=60)
    ap.add_argument('--host-libs', default='', help='a directory of libsystem dylibs to use instead of Sable\'s own (comparisons)')
    ap.add_argument('--zygote', help='launch through the fork server kept in this directory (sabled\'s default)')
    ap.add_argument('--density-only', action='store_true', help='skip the per-app measurements')
    ap.add_argument('--density-animation', default='small', help='SABLE_AGENT_TEST_ANIMATION for every copy: small|full')
    a = ap.parse_args()
    sable_cpus = configure_phone_cpus()
    a.root = os.path.join(a.apple, 'runtime', 'RuntimeRoot')
    a.hostlib = a.host_libs
    a.agent = os.path.join(a.apple, 'agent', 'libSableAgent.dylib')
    a.device_type = os.path.join(a.apple, 'devicetypes', a.device + '.simdevicetype')
    a.cache = '/lab/cache'
    a.exit_after = 900
    os.makedirs(a.cache, exist_ok=True)
    os.makedirs(a.out, exist_ok=True)
    work = '/tmp/lab-bar'
    subprocess.run(['rm', '-rf', work])
    os.makedirs(work)
    host = {'uname': os.uname().release, 'machine': os.uname().machine, 'cpus': os.cpu_count(),
            'mem_gb': round(meminfo()['MemTotal'] / 1048576, 1), 'loadavg_start': open('/proc/loadavg').read().split()[:3],
            'page_size': os.sysconf('SC_PAGE_SIZE'), 'runtime': open(os.path.join(a.apple, 'runtime', 'BUILD')).read().strip()}
    with open('/proc/cpuinfo') as f:
        host['cpu'] = next((l.split(':', 1)[1].strip() for l in f if l.startswith(('model name', 'CPU part'))), '?')
    # the first launch builds the shared TPIDRRO index; not a measurement
    launch_once(a, os.path.join(a.apple, 'apps', a.apps.split(',')[0] + '.app'), work, False)
    res = {'host': host, 'device': a.device, 'sable_cpus': sable_cpus,
           'density_animation': a.density_animation, 'apps': []}
    for name in ([] if a.density_only else [n for n in (a.apps + ',' + a.corpus).split(',') if n]):
        spec = APPS.get(name, {})
        r = measure_app(a, name, spec, work, a.out)
        print(json.dumps(r), file=sys.stderr, flush=True)
        res['apps'].append(r)
    first = a.apps.split(',')[0]
    res['density'] = density(a, first, APPS[first], work, [int(v) for v in a.n.split(',')])
    res['host']['loadavg_end'] = open('/proc/loadavg').read().split()[:3]
    print(json.dumps(res, indent=1))


if __name__ == '__main__':
    main()
