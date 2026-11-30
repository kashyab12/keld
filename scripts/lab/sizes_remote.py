#!/usr/bin/env python3
"""One huge server or many small ones? Run on a lab box (next to bar_remote.py): N = apps-per-vCPU x vCPUs
copies of SandboxDemo, each running the compositor test animation and tapped twice a second, launched in
batches. Prints one JSON object: host CPU utilisation, apps, tap-to-frame p50/p99, frame-time p99
(intervals between presented frames), fps, PSS/USS per app, and host memory used with 0 apps vs N apps.

  sizes_remote.py --apps-per-vcpu 2 [--numa pin|none] [--n N]
"""
import argparse
import json
import os
import resource
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bar_remote as B


def cpu_times():
    with open('/proc/stat') as f:
        v = [int(x) for x in f.readline().split()[1:]]
    return sum(v), v[3] + v[4]  # total, idle+iowait


def used_mb():
    m = B.meminfo()
    return (m['MemTotal'] - m['MemAvailable']) / 1024


def numa_nodes():
    try:
        return sorted(int(d[4:]) for d in os.listdir('/sys/devices/system/node') if d.startswith('node') and d[4:].isdigit())
    except OSError:
        return [0]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--apps-per-vcpu', type=float, default=2.0)
    ap.add_argument('--n', type=int, help='override N')
    ap.add_argument('--numa', choices=['none', 'pin'], default='none')
    ap.add_argument('--app', default='SandboxDemo')
    ap.add_argument('--animation', default='small')
    ap.add_argument('--batch', type=int, default=0, help='apps launched together (default vCPUs/4)')
    ap.add_argument('--settle', type=float, default=20)
    ap.add_argument('--seconds', type=float, default=30)
    ap.add_argument('--sable', default='/lab/target/release/sable')
    ap.add_argument('--apple', default='/lab/apple')
    ap.add_argument('--host-libs', action='store_true', help='the macOS host libraries in /lab/apple/hostlib (as the first size runs did)')
    a = ap.parse_args()
    sable_cpus = B.configure_phone_cpus()
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, (hard, hard))  # hundreds of apps x (log, FIFOs, ring)
    a.root = f'{a.apple}/runtime/RuntimeRoot'
    a.hostlib = f'{a.apple}/hostlib' if a.host_libs else None  # default: Sable's own libsystem (docs/libsystem.md)
    a.agent, a.device_type = f'{a.apple}/agent/libSableAgent.dylib', f'{a.apple}/devicetypes/iPhone 18 Pro.simdevicetype'
    a.cache, a.exit_after, a.launch_timeout = '/lab/cache', 3600, 120
    vcpus = os.cpu_count()
    n = a.n or round(a.apps_per_vcpu * vcpus)
    nodes = numa_nodes()
    work = '/tmp/lab-sizes'
    subprocess.run(['rm', '-rf', work])
    os.makedirs(work)
    app = f'{a.apple}/apps/{a.app}.app'
    B.launch_once(a, app, work, False)  # warm the page cache and the rewrite index
    subprocess.run(['sync'])
    time.sleep(5)
    used0 = used_mb()
    t_l = time.monotonic()
    apps = []
    batch = a.batch or max(4, vcpus // 4)
    for i in range(n):
        prefix = None
        if a.numa == 'pin' and len(nodes) > 1:
            k = nodes[i % len(nodes)]
            prefix = ['numactl', f'--cpunodebind={k}', f'--membind={k}']
        apps.append(B.App(a, app, work, f's{i}', {'SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION': a.animation}, prefix))
        if (i + 1) % batch == 0:
            B.wait_first(apps[-batch:], 60)
    up = B.wait_first(apps, a.launch_timeout)
    launch_s = time.monotonic() - t_l
    time.sleep(a.settle)
    t0 = time.monotonic()
    c0 = cpu_times()
    B.drive(up, a.seconds, 2, B.APPS[a.app]['tap'])
    c1 = cpu_times()
    t1 = time.monotonic()
    util = 100 * (1 - (c1[1] - c0[1]) / max(1, c1[0] - c0[0]))
    lat = [v for x in up for v in x.latencies(t0)]
    intervals, fps = [], []
    for x in up:
        with x.lock:
            ft = [f for f in x.frame_times if t0 <= f < t1]
        fps.append(len(ft) / (t1 - t0))
        intervals += [1000 * (b - c) for c, b in zip(ft, ft[1:])]
    mem = [B.smaps(x.proc.pid) for x in up]
    usedN = used_mb()
    crashed = [os.path.basename(x.dir) for x in apps if x.first is None]
    died = [os.path.basename(x.dir) + ': ' + (open(x.log.name).read().split('guest signal', 1)[1][:80] if 'guest signal' in open(x.log.name).read() else f'exit {x.proc.returncode}')
            for x in up if x.proc.poll() is not None]
    for x in apps:
        x.stop()
    with open('/proc/cpuinfo') as f:
        cpu = next((l.split(':', 1)[1].strip() for l in f if l.startswith(('model name', 'CPU part'))), '?')
    print(json.dumps({
        'sable_cpus': sable_cpus,
        'vcpus': vcpus, 'numa_nodes': len(nodes), 'numa': a.numa, 'cpu': cpu, 'mem_gb': round(B.meminfo()['MemTotal'] / 1048576, 1),
        'n': n, 'launched': len(up), 'crashed': crashed, 'died_during_run': died, 'launch_all_s': round(launch_s, 1), 'apps_per_vcpu': a.apps_per_vcpu,
        'cpu_util_pct': round(util, 1), 'fps_median': round(statistics.median(fps), 1) if fps else None,
        'fps_p5': round(sorted(fps)[int(0.05 * len(fps))], 1) if fps else None,
        'frame_ms_p50': B.pct(intervals, 0.5), 'frame_ms_p99': B.pct(intervals, 0.99),
        'tap_ms_p50': B.pct(lat, 0.5), 'tap_ms_p99': B.pct(lat, 0.99), 'taps': len(lat),
        'pss_mb_median': statistics.median(m.get('pss_mb', 0) for m in mem) if mem else None,
        'uss_mb_median': statistics.median(m.get('uss_mb', 0) for m in mem) if mem else None,
        'host_used_mb_0_apps': round(used0), 'host_used_mb_n_apps': round(usedN),
        'host_mb_per_app': round((usedN - used0) / max(1, len(up)), 1),
        'loadavg': open('/proc/loadavg').read().split()[:3],
    }, indent=1))


if __name__ == '__main__':
    main()
