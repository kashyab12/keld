#!/usr/bin/env python3
"""Inside a lab microVM: start the app (compositor test animation), print LAB_READY, wait for `go` on the
console (so every VM measures in the same window), tap twice a second for LAB_SECONDS, print LAB_RESULT {...}."""
import json
import os
import sys
import time
import types

sys.path.insert(0, '/lab/bin')
import bar_remote as B

secs = float(os.environ.get('LAB_SECONDS', '30'))
A = '/lab/apple'
a = types.SimpleNamespace(sable='/lab/bin/sable', root=f'{A}/runtime/RuntimeRoot', hostlib=f'{A}/hostlib', agent=f'{A}/agent/libSableAgent.dylib',
                          device_type=f'{A}/devicetypes/iPhone 18 Pro.simdevicetype', cache='/lab/cache', exit_after=3600, launch_timeout=180)
os.makedirs('/tmp/w', exist_ok=True)
x = B.App(a, f'{A}/apps/SandboxDemo.app', '/tmp/w', 'g', {'SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION': 'small'})
up = B.wait_first([x], 180)
print('LAB_READY', json.dumps({'first_frame_s': round(x.first, 3) if up else None, 'log': '' if up else open(x.log.name).read()[-400:]}), flush=True)
if not up:
    sys.exit(0)
sys.stdin.readline()  # go
t0 = time.monotonic()
B.drive([x], secs, 2, B.APPS['SandboxDemo']['tap'])
t1 = time.monotonic()
with x.lock:
    ft = [f for f in x.frame_times if t0 <= f < t1]
iv = sorted(round(1000 * (b - c), 2) for c, b in zip(ft, ft[1:]))
lat = x.latencies(t0)
m = B.meminfo()
print('LAB_RESULT', json.dumps({'fps': round(len(ft) / (t1 - t0), 1), 'frame_ms': iv, 'tap_ms': sorted(round(v, 2) for v in lat), 'app': B.smaps(x.proc.pid),
                                'guest_used_mb': round((m['MemTotal'] - m['MemAvailable']) / 1024), 'guest_cached_mb': round(m.get('Cached', 0) / 1024)}), flush=True)
x.stop()
