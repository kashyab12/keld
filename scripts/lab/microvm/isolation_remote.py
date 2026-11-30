#!/usr/bin/env python3
"""Isolation cost: N customers as plain processes vs one microVM each, on one bare-metal lab box.

  isolation_remote.py --mode fc-blk|fc-pmem|ch-blk|ch-pmem --n 32

Every VM: 1 vCPU, --mem MiB, read-only rootfs (sable + guest runner), the iOS runtime as a second read-only
device: virtio-blk (each guest caches the pages it reads in its own memory) or pmem with DAX (guests map
the host's page cache directly, so the runtime's pages are shared across VMs). Each guest runs SandboxDemo
with the compositor test animation; the host releases all of them at once and they tap twice a second.
Prints one JSON object: boot-to-first-frame, fps, frame-time and tap p50/p99 (measured inside the guest),
per-VM host memory (VMM PSS), and host memory used with 0 vs N VMs.
"""
import argparse
import json
import os
import select
import statistics
import subprocess
import sys
import time
import tty

V = '/lab/vm'
KERNEL = V + '/kernel/Image-ubuntu'


def used_mb():
    m = {}
    for line in open('/proc/meminfo'):
        k, v = line.split(':')
        m[k] = int(v.split()[0])
    return (m['MemTotal'] - m['MemAvailable']) / 1024


def pss_mb(pid):
    out = subprocess.run(['sudo', 'cat', f'/proc/{pid}/smaps_rollup'], capture_output=True, text=True).stdout
    d = {l.split()[0].rstrip(':'): int(l.split()[1]) for l in out.splitlines()[1:] if len(l.split()) >= 3}
    return d.get('Pss', 0) / 1024, d.get('Rss', 0) / 1024, (d.get('Private_Clean', 0) + d.get('Private_Dirty', 0)) / 1024


def pct(v, q):
    v = sorted(v)
    return round(v[min(len(v) - 1, int(q * len(v)))], 2) if v else None


def spawn(i, a):
    d = f'/tmp/lab-vm/{i}'
    os.makedirs(d, exist_ok=True)
    vmm, dev = a.mode.split('-')
    args = f'LAB_SECONDS={a.seconds}'
    if vmm == 'fc':
        cfg = {'boot-source': {'kernel_image_path': KERNEL,
                               'boot_args': f'console=ttyS0 reboot=k panic=-1 ro root=/dev/vda init=/init.sh {args}'},
               'drives': [{'drive_id': 'root', 'path_on_host': f'{V}/rootfs.ext4', 'is_root_device': True, 'is_read_only': True}],
               'machine-config': {'vcpu_count': 1, 'mem_size_mib': a.mem}}
        if dev == 'blk':
            cfg['drives'].append({'drive_id': 'rt', 'path_on_host': f'{V}/runtime.ext4', 'is_root_device': False, 'is_read_only': True})
        else:
            cfg['pmem'] = [{'id': 'rt', 'path_on_host': f'{V}/runtime.ext4', 'root_device': False, 'read_only': True}]
        open(f'{d}/cfg.json', 'w').write(json.dumps(cfg))
        cmd = ['sudo', f'{V}/fc/firecracker', '--no-api', '--config-file', f'{d}/cfg.json', '--level', 'Error']
    else:
        cmd = ['sudo', f'{V}/ch/cloud-hypervisor', '--kernel', KERNEL, '--cpus', 'boot=1', '--memory', f'size={a.mem}M',
               '--cmdline', f'console=ttyAMA0 ro root=/dev/vda init=/init.sh {args}', '--disk', f'path={V}/rootfs.ext4,readonly=on,image_type=raw',
               '--console', 'off', '--serial', 'tty']
        cmd += ['--disk', f'path={V}/runtime.ext4,readonly=on,image_type=raw'] if dev == 'blk' else ['--pmem', f'file={V}/runtime.ext4,discard_writes=on']
    # a pseudo-terminal, not pipes: Cloud Hypervisor reads its serial input only from a terminal
    m, sl = os.openpty()
    tty.setraw(sl)
    p = subprocess.Popen(cmd, stdin=sl, stdout=sl, stderr=sl)
    os.close(sl)
    return {'i': i, 'p': p, 'fd': m, 't0': time.monotonic(), 'buf': b'', 'log': open(f'{d}/console.txt', 'wb'), 'ready': None, 'result': None, 'runtime': None}


def pump(vms, until, timeout):
    end = time.monotonic() + timeout
    while time.monotonic() < end and not all(until(v) or v['p'].poll() is not None for v in vms):
        r, _, _ = select.select([v['fd'] for v in vms if v['p'].poll() is None], [], [], 0.5)
        for v in vms:
            if v['fd'] in r:
                try:
                    data = os.read(v['fd'], 65536)
                except OSError:
                    continue
                v['log'].write(data)
                v['buf'] += data
                while b'\n' in v['buf']:
                    line, v['buf'] = v['buf'].split(b'\n', 1)
                    s = line.decode(errors='replace').strip()
                    if 'LAB_READY' in s:
                        v['ready'] = (time.monotonic() - v['t0'], json.loads(s.split('LAB_READY', 1)[1]))
                    elif 'LAB_RESULT' in s:
                        v['result'] = json.loads(s.split('LAB_RESULT', 1)[1])
                    elif 'LAB_RUNTIME' in s:
                        v['runtime'] = s.split('LAB_RUNTIME', 1)[1].strip()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--mode', required=True)
    ap.add_argument('--n', type=int, default=32)
    ap.add_argument('--mem', type=int, default=1024)
    ap.add_argument('--seconds', type=float, default=30)
    ap.add_argument('--settle', type=float, default=20)
    ap.add_argument('--kernel', default='ubuntu', help='ubuntu (the host kernel, FS_DAX) or ch (Cloud Hypervisor guest kernel)')
    a = ap.parse_args()
    global KERNEL
    KERNEL = f'{V}/kernel/' + ('Image-ubuntu' if a.kernel == 'ubuntu' else 'Image')
    subprocess.run(['sudo', 'rm', '-rf', '/tmp/lab-vm'])
    subprocess.run(['sudo', 'sh', '-c', 'sync; echo 3 > /proc/sys/vm/drop_caches'])
    subprocess.run(['cat', f'{V}/runtime.ext4'], stdout=subprocess.DEVNULL)  # the runtime image in the host page cache, as for processes
    time.sleep(3)
    used0 = used_mb()
    vms = []
    for i in range(a.n):
        vms.append(spawn(i, a))
        if (i + 1) % 16 == 0:
            pump(vms[-16:], lambda v: v['ready'], 120)
    pump(vms, lambda v: v['ready'], 300)
    ready = [v for v in vms if v['ready'] and v['ready'][1].get('first_frame_s')]
    time.sleep(a.settle)
    pump(vms, lambda v: False, 0.1)
    # the VMM is a child of sudo: measure the real VMM process
    vmm = []
    for v in ready:
        kids = subprocess.run(['pgrep', '-P', str(v['p'].pid)], capture_output=True, text=True).stdout.split()
        vmm.append(pss_mb(int(kids[0])) if kids else (0, 0, 0))
    usedN = used_mb()
    for v in ready:
        os.write(v['fd'], b'go\n')
    pump(ready, lambda v: v['result'], a.seconds + 90)
    res = [v['result'] for v in ready if v['result']]
    for v in vms:
        if v['p'].poll() is None:
            subprocess.run(['sudo', 'pkill', '-P', str(v['p'].pid)])
    fr = [x for r in res for x in r['frame_ms']]
    tap = [x for r in res for x in r['tap_ms']]
    failed = [{'i': v['i'], 'tail': open(v['log'].name, 'rb').read()[-300:].decode(errors='replace')} for v in vms if v not in ready][:4]
    print(json.dumps({
        'mode': a.mode, 'n': a.n, 'ready': len(ready), 'results': len(res), 'mem_mib_per_vm': a.mem, 'runtime_device': next((v['runtime'] for v in vms if v['runtime']), None),
        'boot_to_first_frame_s_median': round(statistics.median(v['ready'][0] for v in ready), 2) if ready else None,
        'app_first_frame_in_guest_s_median': round(statistics.median(v['ready'][1]['first_frame_s'] for v in ready), 3) if ready else None,
        'fps_median': round(statistics.median(r['fps'] for r in res), 1) if res else None,
        'frame_ms_p50': pct(fr, 0.5), 'frame_ms_p99': pct(fr, 0.99), 'tap_ms_p50': pct(tap, 0.5), 'tap_ms_p99': pct(tap, 0.99),
        'guest_app_pss_mb_median': statistics.median(r['app'].get('pss_mb', 0) for r in res) if res else None,
        'guest_used_mb_median': statistics.median(r['guest_used_mb'] for r in res) if res else None,
        'vmm_pss_mb_median': round(statistics.median(m[0] for m in vmm), 1) if vmm else None,
        'vmm_rss_mb_median': round(statistics.median(m[1] for m in vmm), 1) if vmm else None,
        'host_used_mb_0': round(used0), 'host_used_mb_n': round(usedN), 'host_mb_per_customer': round((usedN - used0) / max(1, len(ready)), 1),
        'loadavg': open('/proc/loadavg').read().split()[:3], 'failed': failed,
    }, indent=1))


if __name__ == '__main__':
    main()
