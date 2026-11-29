#!/usr/bin/env python3
"""Fleet driver: N concurrent Sable processes, each running the FirstFrame app
with its own input FIFO and frames directory, driven by continuous taps.

Each instance is a separate `sable run ... ENGINE` process (interp, jit or native). The driver talks to it
only through its FIFO (JSON-lines touch events) and the files Sable writes
(NNNN.rgba, then NNNN.sha256 renamed into place). Linux only (inotify).

Every presented frame is checked: every one of its 390x844 pixels must equal
the color the previous tap's x implies (frame 1 red; x < 195 blue; otherwise
green), and a frame nobody requested is a failure. Delivered fps counts only
verified frames that answer a tap.

Two present paths:
  --present files  Sable writes NNNN.rgba and NNNN.sha256 (its SHA-256 on every
                   frame); the driver watches with inotify and checks every hash.
  --present ring   Sable copies each frame into a shared-memory ring (/dev/shm)
                   and writes "n slot [sha]" to a notify FIFO; the driver reads
                   the pixels from its own mapping of the ring. Sable hashes only
                   every --sha-every'th frame, and the driver checks those hashes.

  python3 fleet.py run --n 100 --duration 20 --rate 30 --out results/n100
  python3 fleet.py run --n 100 --duration 10 --rate 30 --thumbs --out results/video
"""
import argparse
import ctypes
import hashlib
import json
import math
import mmap
import multiprocessing as mp
import os
from pathlib import Path
import platform
import random
import resource
import select
import shutil
import struct
import subprocess
import sys
import time
import zlib

W, H = 390, 844
HALF = W / 2
RED, BLUE, GREEN = bytes([0, 0, 255, 255]), bytes([255, 0, 0, 255]), bytes([0, 255, 0, 255])  # BGRA
NAMES = {RED: 'red', BLUE: 'blue', GREEN: 'green'}
REF = {c: c * (W * H) for c in NAMES}
THUMB_STEP = 5
FRAME = W * H * 4
RING_HEADER = 4096
IN_MOVED_TO = 0x80
ROOT = Path(__file__).resolve().parent.parent.parent
libc = ctypes.CDLL(None, use_errno=True)


class Inotify:
    def __init__(self):
        self.fd = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
        if self.fd < 0:
            raise OSError(ctypes.get_errno(), 'inotify_init1')
        self.keys = {}

    def watch(self, path, key):
        wd = libc.inotify_add_watch(self.fd, str(path).encode(), IN_MOVED_TO)
        if wd < 0:
            raise OSError(ctypes.get_errno(), 'inotify_add_watch ' + str(path))
        self.keys[wd] = key

    def events(self):
        out = []
        while True:
            try:
                buf = os.read(self.fd, 1 << 16)
            except BlockingIOError:
                return out
            i = 0
            while i < len(buf):
                wd, _mask, _cookie, n = struct.unpack_from('iIII', buf, i)
                out.append((self.keys.get(wd), buf[i + 16:i + 16 + n].rstrip(b'\0').decode()))
                i += 16 + n


def ns():
    return time.monotonic_ns()


def pct(values, q):
    if not values:
        return None
    s = sorted(values)
    return s[min(len(s) - 1, max(0, math.ceil(q * len(s)) - 1))]


class Instance:
    def __init__(self, idx, o, rng):
        self.idx = idx
        self.dir = o.work / f'i{idx:03d}'
        self.dir.mkdir(parents=True)
        self.frames = self.dir / 'frames'
        self.frames.mkdir()
        self.fifo = self.dir / 'input'
        os.mkfifo(self.fifo)
        d = o.dir
        cmd = [str(o.sable), 'run', str(d / o.app), o.engine, str(o.budget), '--main']
        for lib in ['UIKit', 'Foundation', 'libobjc', 'libSystem']:
            cmd += ['--lib', str(d / f'{lib}.dylib')]
        cmd += ['--info-plist', str(o.plist), '--input', str(self.fifo), '--frames', str(self.frames)]
        self.ring = self.mm = self.notify = None
        if o.present == 'ring':
            self.ring = self.dir / 'ring'
            notify = self.dir / 'notify'
            os.mkfifo(notify)
            # Open the read end first so Sable's blocking open for write succeeds at once.
            self.notify = os.open(notify, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
            self.buf = b''
            cmd += ['--frame-ring', str(self.ring), '--frame-notify', str(notify),
                    '--frame-slots', str(o.slots), '--frame-sha-every', str(o.sha_every)]
        self.stderr = open(self.dir / 'stderr.txt', 'wb')
        self.launched = ns()
        self.proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=self.stderr)
        self.fd = None
        self.rng = rng
        self.next_frame = 1
        self.expected = RED
        self.pending = None      # (sent_ns, frame_no) for the tap in flight
        self.next_tap = None     # ns when the next tap may be sent
        self.first_frame_ns = None
        self.arrivals = []       # (ns, frame) of verified tap answers
        self.latencies = []      # (sent_ns, latency_ns)
        self.verified = 0
        self.sha_checked = 0
        self.failures = []
        self.color_counts = {'red': 0, 'blue': 0, 'green': 0}
        self.thumbs = open(self.dir / 'thumbs.bin', 'wb') if o.thumbs else None
        self.keep = o.keep_frames
        self.o_slots = o.slots

    def open_input(self):
        if self.fd is None:
            try:
                self.fd = os.open(self.fifo, os.O_WRONLY | os.O_NONBLOCK)
            except OSError:
                return False
        return True

    def fail(self, why):
        if len(self.failures) < 20:
            self.failures.append(why)

    def on_file(self, name, now):
        if not name.endswith('.sha256'):
            return
        n = int(name.split('.')[0])
        if not self.expect(n):
            return
        stem = self.frames / name[:-len('.sha256')]
        pixels = (stem.with_suffix('.rgba')).read_bytes()
        digest = (stem.with_suffix('.sha256')).read_text().strip()
        if not (self.keep and n <= 2):
            os.unlink(stem.with_suffix('.rgba'))
        self.check(n, pixels, digest, now)

    def on_notify(self, now):
        """Read the notify FIFO; check each announced frame from the shared-memory ring."""
        try:
            data = os.read(self.notify, 1 << 12)
        except BlockingIOError:
            return True
        if not data:
            return False  # Sable closed its end
        self.buf += data
        *lines, self.buf = self.buf.split(b'\n')
        for line in lines:
            parts = line.decode().split()
            n, slot = int(parts[0]), int(parts[1])
            digest = parts[2] if len(parts) > 2 else None
            if not self.expect(n):
                continue
            if self.mm is None:
                with open(self.ring, 'rb') as f:
                    self.mm = mmap.mmap(f.fileno(), 0, prot=mmap.PROT_READ)
                if self.mm[:8] != b'SABLRING' or struct.unpack_from('<5I', self.mm, 8) != (1, W, H, W * 4, self.o_slots):
                    self.fail('bad ring header')
                    return
            at, tag = RING_HEADER + slot * FRAME, 64 + 8 * slot
            before = struct.unpack_from('<Q', self.mm, tag)[0]
            pixels = self.mm[at:at + FRAME]
            after = struct.unpack_from('<Q', self.mm, tag)[0]
            if before != n or after != n:
                self.fail(f'frame {n}: ring slot {slot} holds {before}/{after}')
                continue
            self.check(n, pixels, digest, now)
        return True

    def expect(self, n):
        if n != self.next_frame:
            self.fail(f'unexpected frame {n}, wanted {self.next_frame}')
            return False
        if n > 1 and self.pending is None:
            self.fail(f'frame {n} was not requested')
            return False
        return True

    def check(self, n, pixels, digest, now):
        if digest is not None:
            self.sha_checked += 1
        if len(pixels) != FRAME or (digest is not None and hashlib.sha256(pixels).hexdigest() != digest):
            self.fail(f'frame {n} hash/size mismatch')
        elif pixels != REF[self.expected]:
            got = {NAMES.get(pixels[i:i + 4], 'other') for i in range(0, len(pixels), 4 * 997)}
            self.fail(f'frame {n} not uniformly {NAMES[self.expected]} (sampled {sorted(got)})')
        else:
            self.verified += 1
            self.color_counts[NAMES[self.expected]] += 1
        if self.thumbs is not None:
            # Strided sample of the bytes Sable wrote: every 5th pixel of every 5th row, BGRA.
            data = np.frombuffer(pixels, np.uint8).reshape(H, W, 4)[::THUMB_STEP, ::THUMB_STEP].tobytes()
            blob = zlib.compress(data, 1)
            self.thumbs.write(struct.pack('<qII', now, n, len(blob)) + blob)
        if n == 1:
            self.first_frame_ns = now
        if self.pending is not None:
            sent, _ = self.pending
            self.latencies.append((sent, now - sent))
            self.arrivals.append((now, n))
            self.pending = None
        self.next_frame = n + 1

    def tap(self, now):
        x = round(self.rng.uniform(0, W - 1e-3), 3)
        y = round(self.rng.uniform(0, H - 1e-3), 3)
        line = json.dumps({'type': 'touch', 'phase': 'began', 'x': x, 'y': y}, separators=(',', ':')) + '\n'
        self.expected = BLUE if x < HALF else GREEN
        self.pending = (now, self.next_frame)
        os.write(self.fd, line.encode())

    def quit(self):
        try:
            if self.fd is not None:
                os.write(self.fd, b'{"type":"quit"}\n')
        except OSError as e:
            self.fail(f'quit write: {e}')


def worker(o, indices, seed, conn):
    rng = random.Random(seed)
    ep = select.epoll()
    ino = Inotify() if o.present == 'files' else None
    if ino:
        ep.register(ino.fd, select.EPOLLIN)
    insts, by_fd = {}, {}
    for i in indices:
        inst = Instance(i, o, random.Random(rng.getrandbits(64)))
        if ino:
            ino.watch(inst.frames, i)
        else:
            ep.register(inst.notify, select.EPOLLIN)
            by_fd[inst.notify] = inst
        insts[i] = inst

    def pump(timeout):
        """Wait up to timeout seconds; check every frame that landed meanwhile."""
        # select() on the epoll fd keeps microsecond timeouts (epoll.poll rounds up to ms).
        ready = ep.poll(0) if select.select([ep.fileno()], [], [], timeout)[0] else []
        if ino and ready:
            for key, name in ino.events():
                insts[key].on_file(name, ns())
        for fd, _ in ([] if ino else ready):
            if not by_fd[fd].on_notify(ns()):
                ep.unregister(fd)
    pending_open = set(insts)
    deadline = ns() + int(120e9)
    # Startup: open FIFOs and wait for every frame 1.
    while ns() < deadline:
        pending_open = {i for i in pending_open if not insts[i].open_input()}
        pump(0)
        if not pending_open and all(x.next_frame > 1 for x in insts.values()):
            break
        if any(x.proc.poll() is not None for x in insts.values()):
            break
        pump(0.02)
    startup = {i: (x.first_frame_ns - x.launched) / 1e9 if x.first_frame_ns else None for i, x in insts.items()}
    conn.send({'ready': all(x.first_frame_ns for x in insts.values()), 'pids': {i: x.proc.pid for i, x in insts.items()}})
    t0, w0, w1 = conn.recv()  # tapping starts at t0, measurement window [w0, w1)
    period = int(1e9 / o.rate) if o.rate else 0
    ru0 = None
    for x in insts.values():
        x.next_tap = t0
    while True:
        now = ns()
        if ru0 is None and now >= w0:
            ru0 = resource.getrusage(resource.RUSAGE_SELF)
        if now >= w1:
            break
        wake = w1
        for x in insts.values():
            if x.pending is None and x.fd is not None and not x.failures:
                if now >= x.next_tap:
                    try:
                        x.tap(now)
                    except OSError as e:
                        x.fail(f'tap write: {e}')
                        continue
                    x.next_tap = now + period
                else:
                    wake = min(wake, x.next_tap)
        timeout = max(0, (wake - ns()) / 1e9)
        pump(timeout)
    ru1 = resource.getrusage(resource.RUSAGE_SELF)
    # Drain taps still in flight, then quit.
    drain = ns() + int(5e9)
    while ns() < drain and any(x.pending for x in insts.values()):
        pump(0.05)
    for x in insts.values():
        x.quit()
    out = {}
    for i, x in insts.items():
        try:
            code = x.proc.wait(30)
        except subprocess.TimeoutExpired:
            x.proc.kill()
            code = x.proc.wait()
        x.stderr.close()
        if x.thumbs:
            x.thumbs.close()
        if code != 0:
            x.fail(f'exit {code}: ' + (x.dir / 'stderr.txt').read_text(errors='replace')[-300:])
        in_window = [a for a in x.arrivals if w0 <= a[0] < w1]
        lat = [l for s, l in x.latencies if w0 <= s < w1]
        out[i] = {'startup_s': startup[i], 'frames_in_window': len(in_window), 'fps': len(in_window) / ((w1 - w0) / 1e9),
                  'lat_ms': [l / 1e6 for l in lat], 'verified_total': x.verified, 'frames_total': x.next_frame - 1,
                  'sha_checked': x.sha_checked,
                  'colors': x.color_counts, 'failures': x.failures, 'exit': code,
                  'arrivals': [(a - t0, n) for a, n in x.arrivals] if o.thumbs else None}
    cpu = (ru1.ru_utime + ru1.ru_stime) - (ru0.ru_utime + ru0.ru_stime) if ru0 else None
    conn.send({'instances': out, 'driver_cpu_s': cpu})


def proc_cpu_ticks(pid):
    try:
        f = open(f'/proc/{pid}/stat').read().rsplit(')', 1)[1].split()
        return int(f[11]) + int(f[12])
    except (OSError, IndexError):
        return None


def rss_pss_kib(pid):
    rss = pss = None
    try:
        for line in open(f'/proc/{pid}/smaps_rollup'):
            if line.startswith('Rss:'):
                rss = int(line.split()[1])
            elif line.startswith('Pss:'):
                pss = int(line.split()[1])
    except OSError:
        pass
    return rss, pss


def host_cpu():
    v = list(map(int, open('/proc/stat').readline().split()[1:]))
    idle = v[3] + v[4]
    return sum(v[:8]) - idle, sum(v[:8])


def meminfo():
    m = {}
    for line in open('/proc/meminfo'):
        k, v = line.split(':')
        m[k] = int(v.split()[0])
    return m


def run(o):
    o.work = Path(o.workdir) / f'fleet-{o.n}-{os.getpid()}'
    o.out.mkdir(parents=True, exist_ok=True)
    seed = o.seed if o.seed is not None else random.SystemRandom().randrange(2 ** 32)
    mem_before = meminfo()
    per = o.per_worker
    groups = [list(range(k, min(o.n, k + per))) for k in range(0, o.n, per)]
    ctx = mp.get_context('fork')
    pipes, procs = [], []
    t_launch = ns()
    for g, idx in enumerate(groups):
        a, b = ctx.Pipe()
        p = ctx.Process(target=worker, args=(o, idx, seed * 1000 + g, b))
        p.start()
        pipes.append(a)
        procs.append(p)
    ready = [c.recv() for c in pipes]
    t_ready = ns()
    pids = {i: pid for r in ready for i, pid in r['pids'].items()}
    ok_start = all(r['ready'] for r in ready)
    t0 = ns() + int(0.5e9)
    w0 = t0 + int(o.warmup * 1e9)
    w1 = w0 + int(o.duration * 1e9)
    if not ok_start:
        w0 = w1 = t0  # skip measurement but still collect failures
    for c in pipes:
        c.send((t0, w0, w1))
    hz = os.sysconf('SC_CLK_TCK')
    samples = []
    mid_mem = None
    while ns() < w0:
        time.sleep(0.01)
    c0 = host_cpu()
    p0 = {i: proc_cpu_ticks(pid) for i, pid in pids.items()}
    last = c0
    while ns() < w1:
        time.sleep(min(1.0, max(0, (w1 - ns()) / 1e9)))
        c = host_cpu()
        m = meminfo()
        samples.append({'t_s': (ns() - t0) / 1e9, 'host_cpu_pct': 100 * (c[0] - last[0]) / max(1, c[1] - last[1]),
                        'mem_available_mib': m['MemAvailable'] / 1024})
        last = c
        if len(samples) == max(1, int(o.duration // 2)):
            mid_mem = {i: rss_pss_kib(pid) for i, pid in pids.items()}
    c1 = host_cpu()
    p1 = {i: proc_cpu_ticks(pid) for i, pid in pids.items()}
    end_mem = {i: rss_pss_kib(pid) for i, pid in pids.items()}
    if mid_mem is None:
        mid_mem = end_mem
    results = [c.recv() for c in pipes]
    for p in procs:
        p.join()
    inst = {i: v for r in results for i, v in r['instances'].items()}
    dur = (w1 - w0) / 1e9
    ncpu = os.cpu_count()
    fps = [inst[i]['fps'] for i in sorted(inst)]
    lat = [l for v in inst.values() for l in v['lat_ms']]
    worst_p99 = max((pct(v['lat_ms'], 0.99) or 0) for v in inst.values())
    sable_cpu_s = sum((p1[i] - p0[i]) for i in pids if p0[i] is not None and p1[i] is not None) / hz
    rss = sorted(v[0] for v in mid_mem.values() if v[0])
    pss = sorted(v[1] for v in mid_mem.values() if v[1])
    failures = {i: v['failures'] for i, v in inst.items() if v['failures']}
    frames_checked = sum(v['frames_total'] for v in inst.values())
    verified = sum(v['verified_total'] for v in inst.values())
    sha_checked = sum(v['sha_checked'] for v in inst.values())
    summary = {
        'n': o.n, 'engine': o.engine, 'present': o.present, 'sha_every': o.sha_every if o.present == 'ring' else 1, 'app': o.app, 'rate_hz': o.rate, 'window_s': dur, 'warmup_s': o.warmup, 'seed': seed,
        'startup_all_ready_s': (t_ready - t_launch) / 1e9,
        'startup_first_frame_s_max': max((v['startup_s'] or 0) for v in inst.values()),
        'fps_per_instance': {'min': min(fps), 'p50': pct(fps, 0.5), 'mean': sum(fps) / len(fps), 'max': max(fps)},
        'aggregate_fps': sum(fps),
        'latency_ms': {'p50': pct(lat, 0.5), 'p99': pct(lat, 0.99), 'max': max(lat) if lat else None, 'worst_instance_p99': worst_p99, 'samples': len(lat)},
        'frames_checked': frames_checked, 'frames_verified_pixels_and_hash': verified, 'frames_sha_checked': sha_checked,
        'failures': failures,
        'colors': {c: sum(v['colors'][c] for v in inst.values()) for c in ['red', 'blue', 'green']},
        'host_cpu_pct_all_vcpus': 100 * (c1[0] - c0[0]) / max(1, c1[1] - c0[1]),
        'sable_cpu_pct_of_host': 100 * sable_cpu_s / dur / ncpu,
        'sable_cpu_ms_per_frame': 1000 * sable_cpu_s / max(1, sum(v['frames_in_window'] for v in inst.values())),
        'driver_cpu_pct_of_host': 100 * sum(r['driver_cpu_s'] or 0 for r in results) / dur / ncpu,
        'rss_mib_per_instance': {'p50': pct(rss, 0.5) / 1024, 'max': rss[-1] / 1024} if rss else None,
        'pss_mib_per_instance': {'p50': pct(pss, 0.5) / 1024, 'max': pss[-1] / 1024} if pss else None,
        'mem_available_mib': {'before': mem_before['MemAvailable'] / 1024, 'min_during': min(s['mem_available_mib'] for s in samples) if samples else None,
                              'total': mem_before['MemTotal'] / 1024},
        'vcpus': ncpu, 'driver_workers': len(groups), 'samples': samples,
    }
    summary['sustains_30fps'] = bool(o.rate == 30 and not failures and summary['fps_per_instance']['min'] >= 29.0)
    (o.out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    (o.out / 'instances.json').write_text(json.dumps({i: {k: v for k, v in d.items() if k not in ('lat_ms', 'arrivals')} for i, d in inst.items()}, indent=1) + '\n')
    if o.thumbs:
        (o.out / 'timeline.json').write_text(json.dumps({'t0_ns': 0, 'warmup_s': o.warmup, 'window_s': dur, 'samples': samples,
                                                          'arrivals': {i: v['arrivals'] for i, v in inst.items()}}) + '\n')
        for i in inst:
            shutil.move(str(o.work / f'i{i:03d}' / 'thumbs.bin'), str(o.out / f'thumbs-{i:03d}.bin'))
    if not o.keep_work:
        shutil.rmtree(o.work, ignore_errors=True)
    brief = {k: summary[k] for k in ['n', 'fps_per_instance', 'latency_ms', 'host_cpu_pct_all_vcpus', 'sable_cpu_pct_of_host',
                                     'driver_cpu_pct_of_host', 'sable_cpu_ms_per_frame', 'rss_mib_per_instance', 'mem_available_mib',
                                     'frames_checked', 'frames_verified_pixels_and_hash', 'frames_sha_checked', 'sustains_30fps']}
    brief['failures'] = len(failures)
    print(json.dumps(brief), flush=True)
    return summary


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('cmd', choices=['run'])
    p.add_argument('--n', type=int, required=True)
    p.add_argument('--duration', type=float, default=20)
    p.add_argument('--warmup', type=float, default=3)
    p.add_argument('--rate', type=float, default=30, help='taps per second per instance; 0 = tap as soon as each frame lands')
    p.add_argument('--engine', choices=['interp', 'jit', 'native'], default='jit')
    p.add_argument('--sable', type=Path, default=ROOT / 'target/release/sable')
    p.add_argument('--dir', type=Path, default=ROOT / 'artifacts/firstframe')
    p.add_argument('--app', default='FirstFrame-Os-llvm')
    p.add_argument('--plist', type=Path, default=ROOT / 'modules/sable/fixtures/apps/FirstFrame/Info.bplist')
    p.add_argument('--budget', type=int, default=10 ** 15)
    p.add_argument('--present', choices=['files', 'ring'], default='files')
    p.add_argument('--slots', type=int, default=4, help='ring slots per instance')
    p.add_argument('--sha-every', type=int, default=30, help='ring: Sable hashes every Kth frame, the driver checks it (0: never)')
    p.add_argument('--per-worker', type=int, default=8)
    p.add_argument('--workdir', default='/dev/shm')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--seed', type=int)
    p.add_argument('--thumbs', action='store_true', help='store a strided 1/5 sample of every frame for the video')
    p.add_argument('--keep-frames', action='store_true', help='keep frames 1 and 2 of every instance')
    p.add_argument('--keep-work', action='store_true')
    o = p.parse_args()
    if o.thumbs:
        global np
        import numpy as np
    if platform.system() != 'Linux':
        sys.exit('fleet.py needs Linux (inotify, /proc)')
    summary = run(o)
    sys.exit(0 if not summary['failures'] else 1)


if __name__ == '__main__':
    main()
