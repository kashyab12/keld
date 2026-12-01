#!/usr/bin/env python3
"""One settled frame of an app under `sable sim`, as PNG, with optional input first.

  python3 shot_remote.py OUT.png [--app SandboxDemo] [--device 'iPhone 18 Pro'] [--agent PATH]
         [--env K=V ...] [--input JSONLINE ...] [--settle S]

Input lines go to the app's input FIFO in order, 0.3 s apart (a line {"sleep": S} waits S s).
Uses bar_remote.App, like the bar suite.
"""
import argparse, json, os, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bar_remote as B

ap = argparse.ArgumentParser()
ap.add_argument('out')
ap.add_argument('--sable', default='/lab/target/release/sable')
ap.add_argument('--apple', default='/lab/apple')
ap.add_argument('--app', default='SandboxDemo')
ap.add_argument('--device', default='iPhone 18 Pro')
ap.add_argument('--agent', default='')
ap.add_argument('--env', action='append', default=[])
ap.add_argument('--input', action='append', default=[])
ap.add_argument('--settle', type=float, default=3)
a = ap.parse_args()
a.root = os.path.join(a.apple, 'runtime', 'RuntimeRoot')
a.hostlib = ''
a.agent = a.agent or os.path.join(a.apple, 'agent', 'libSableAgent.dylib')
a.device_type = os.path.join(a.apple, 'devicetypes', a.device + '.simdevicetype')
a.cache, a.exit_after = '/lab/cache', 300
env = {}
for kv in a.env:
    k, v = kv.split('=', 1)
    env[k] = v
    env['SIMCTL_CHILD_' + k] = v
work = '/tmp/lab-shot'
os.makedirs(work, exist_ok=True)
x = B.App(a, os.path.join(a.apple, 'apps', a.app + '.app'), work, os.path.basename(a.out), env)
if not B.wait_first([x], 60):
    print(open(x.log.name).read()[-1500:], file=sys.stderr)
    x.stop()
    sys.exit(1)
time.sleep(a.settle)
for line in a.input:
    ev = json.loads(line)
    if 'sleep' in ev:
        time.sleep(ev['sleep'])
        continue
    x.send(**ev)
    time.sleep(0.3)
if a.input:
    time.sleep(a.settle)
w, h = x.png(a.out)
print(json.dumps({'png': a.out, 'w': w, 'h': h, 'frames': x.frames, 'log': x.log.name}))
x.stop()
