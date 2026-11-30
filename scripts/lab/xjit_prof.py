"""Profile an app under xjit on an x86 lab box (run it there, with sudo for perf).

  python3 xjit_prof.py blocks APP [--anim full] [--secs 10]   guest-PC hot blocks of translated code
  python3 xjit_prof.py helpers APP [--anim full] [--secs 30]  helper calls by encoding (Rd/Rn masked)
  python3 xjit_prof.py elf FILE.elf                            hot blocks of a `sable xjit` program

The app runs like the bar suite runs it (frame ring, test animation); `blocks`
uses SABLE_XJIT_PERFMAP=1 and `perf record`, attaching after launch so only the
steady state is sampled. Prints numbers and guest addresses only."""
import argparse
import bisect
import collections
import glob
import os
import subprocess
import sys
import time

SABLE = '/lab/target/release/sable'
APPLE = '/lab/apple'


def sim_cmd(app):
    return [SABLE, 'sim', '--root', f'{APPLE}/runtime/RuntimeRoot', '--device-type', f'{APPLE}/devicetypes/iPhone 18 Pro.simdevicetype',
            '--agent', f'{APPLE}/agent/libSableAgent.dylib', '--frame-ring', '/tmp/xjit-prof-ring', '--frame-slots', '2',
            f'{APPLE}/apps/{app}.app/{app}']


def sim_env(anim, secs, extra):
    env = dict(os.environ, SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION=anim, SABLE_SIM_HOME='/tmp/xjit-prof-home',
               SABLE_SIM_CACHE='/lab/cache', SABLE_EXIT_AFTER=str(secs),
               SABLE_SANDBOX='off')  # the perf map is written to /tmp, outside the sandbox's paths
    env.update(extra)
    return env


def hot(mapfile, ips, maps, top):
    blocks = sorted((int(a, 16), int(n, 16), int(g[2:], 16)) for a, n, g in (l.split() for l in open(mapfile)))
    starts = [b[0] for b in blocks]
    regions = []
    for l in maps:
        f = l.split()
        lo, hi = (int(x, 16) for x in f[0].split('-'))
        regions.append((lo, hi, int(f[2], 16), f[5].split('/')[-1] if len(f) > 5 else 'anon'))

    def where(pc):
        for lo, hi, off, name in regions:
            if lo <= pc < hi:
                return f'{name}+{pc - lo + off:x}'
        return '?'
    c = collections.Counter()
    tot = jit = 0
    for ip in ips:
        tot += 1
        i = bisect.bisect_right(starts, ip) - 1
        if i >= 0 and ip < blocks[i][0] + blocks[i][1]:
            jit += 1
            c[(blocks[i][2], blocks[i][1])] += 1
    print(f'samples {tot}, in translated code {100 * jit / max(tot, 1):.1f}%, blocks {len(blocks)}')
    for (g, n), v in c.most_common(top):
        print(f'{100 * v / tot:5.1f}%  guest {g:#x}  {where(g)}  host bytes {n}')


def perf_ips(data):
    out = subprocess.run(['sudo', 'perf', 'script', '-i', data, '-F', 'ip'], capture_output=True, text=True).stdout
    return [int(l.strip(), 16) for l in out.split() if l.strip()]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('mode', choices=['blocks', 'helpers', 'elf'])
    ap.add_argument('target')
    ap.add_argument('--anim', default='full')
    ap.add_argument('--secs', type=int, default=0)
    ap.add_argument('--settle', type=int, default=22)
    ap.add_argument('--top', type=int, default=16)
    o = ap.parse_args()
    for f in glob.glob('/tmp/perf-*.map'):
        subprocess.run(['sudo', 'rm', '-f', f])
    if o.mode == 'elf':
        data = '/tmp/xjit-prof.data'
        subprocess.run(['sudo', '-E', 'perf', 'record', '-q', '-o', data, SABLE, 'xjit', o.target],
                       env=dict(os.environ, SABLE_XJIT_PERFMAP='1', SABLE_SANDBOX='off'), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        hot(max(glob.glob('/tmp/perf-*.map'), key=os.path.getmtime), perf_ips(data), [], o.top)
        return
    if o.mode == 'helpers':
        secs = o.secs or 30
        p = subprocess.run(sim_cmd(o.target), env=sim_env(o.anim, secs, {'SABLE_XJIT_HELPER_STATS': '1'}),
                           capture_output=True, text=True)
        lines = [l for l in p.stderr.split('\n') if 'xjit helper' in l or 'xjit: translated' in l]
        print('\n'.join(lines[:o.top + 1]))
        return
    secs = o.secs or 10
    p = subprocess.Popen(sim_cmd(o.target), env=sim_env(o.anim, o.settle + secs + 15, {'SABLE_XJIT_PERFMAP': '1'}),
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(o.settle)
    # the app may run in a child of `sable sim`: profile the process that translates
    mapfile = max(glob.glob('/tmp/perf-*.map'), key=os.path.getmtime)
    pid = mapfile.split('-')[-1].split('.')[0]
    maps = open(f'/proc/{pid}/maps').read().split('\n')
    cpu = subprocess.run(['ps', '-o', 'pcpu=', '-p', pid], capture_output=True, text=True).stdout.strip()
    data = '/tmp/xjit-prof.data'
    subprocess.run(['sudo', 'perf', 'record', '-q', '-p', pid, '-o', data, '--', 'sleep', str(secs)],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ips = perf_ips(data)
    p.wait()
    print(f'cpu {cpu}%')
    hot(mapfile, ips, [l for l in maps if l], o.top)


if __name__ == '__main__':
    sys.exit(main())
