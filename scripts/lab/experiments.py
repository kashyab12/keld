#!/usr/bin/env python3
"""Scheduled big-box experiments, each on its own box that is terminated the moment the run ends
(and confirmed terminated with the AWS CLI). Results: evidence/lab/sizes/, evidence/lab/isolation/.

  experiments.py sizes TYPE [--apps-per-vcpu 1.75] [--numa none,pin]
  experiments.py isolation TYPE [--n 32] [--modes process,fc-blk,fc-pmem,ch-pmem]
"""
import argparse
import datetime
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import lab  # noqa: E402

TARGET = 'metal'  # --target: metal (sizes) or metal-clean (microVMs; a clean volume filled from the Mac host)


def push(st, files):
    for f in files:
        lab.remote(st, f'mkdir -p /lab/bin && cat > /lab/bin/{f.name}', input=f.read_bytes())


def confirm_down(st):
    lab.down_linux(TARGET)
    cur = lab.aws('ec2', 'describe-instances', '--instance-ids', st['instance'])['Reservations'][0]['Instances'][0]['State']['Name']
    lab.log(f'{st["instance"]} ({st["type"]}): {cur}')
    return cur


def main():
    p = argparse.ArgumentParser()
    p.add_argument('kind', choices=['sizes', 'isolation'])
    p.add_argument('type')
    p.add_argument('--apps-per-vcpu', type=float, default=1.75)
    p.add_argument('--numa', default='none')
    p.add_argument('--n', type=int, default=32)
    p.add_argument('--modes', default='process,fc-blk,fc-pmem,ch-pmem')
    p.add_argument('--hours', type=float, default=1.5)
    p.add_argument('--target', default='metal')
    p.add_argument('--ref', default='main')
    p.add_argument('--extra', default='', help='more sizes_remote.py arguments')
    o = p.parse_args()
    global TARGET
    TARGET = o.target
    out = lab.ROOT / 'evidence' / 'lab' / o.kind
    out.mkdir(parents=True, exist_ok=True)
    day = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%d')
    st = lab.up_linux(TARGET, type('O', (), {'type': o.type, 'hours': o.hours})())
    results = []
    try:
        if lab.TARGETS[TARGET].get('clean') and not lab.remote(st, 'cat /lab/apple/runtime/BUILD 2>/dev/null', check=False).strip():
            import mac
            mac.main(type('O', (), {'ref': 'main', 'target': TARGET, 'no_build': True})(), lab)
        if lab.TARGETS[TARGET].get('clean'):
            import mac
            for sub in ('agent', 'apps'):  # SDK-built on the Mac host; tiny
                if not lab.remote(st, f'ls /lab/apple/{sub} 2>/dev/null', check=False).strip():
                    mac.to_linux(lab, lab.load('mac'), TARGET, f'/Users/ec2-user/lab/built/{sub}', '/lab/apple')
        lab.sync(TARGET, type('O', (), {'ref': o.ref, 'apple': False})())
        st = lab.load(TARGET)
        push(st, [HERE / 'bar_remote.py', HERE / 'sizes_remote.py'] + sorted(f for f in (HERE / 'microvm').glob('*') if f.is_file()))
        lab.remote(st, 'sudo apt-get install -y -qq numactl >/dev/null 2>&1; true')
        meta = {'instance_type': o.type, 'usd_per_hour': lab.PRICE.get(o.type), 'commit': st['synced']['sha'], 'region': lab.REGION}
        if o.kind == 'sizes':
            for numa in o.numa.split(','):
                r = lab.remote(st, f'cd /lab/bin && {lab.phone_cpu_env()}python3 sizes_remote.py --apps-per-vcpu {o.apps_per_vcpu} --numa {numa} {o.extra} 2>/lab/out/sizes.log', check=False).decode()
                try:
                    r = json.loads(r)
                except json.JSONDecodeError:
                    r = {'error': lab.remote(st, 'tail -c 1500 /lab/out/sizes.log', check=False).decode()}
                r.update(meta)
                if r.get('launched'):
                    r['apps_per_usd_hour'] = round(r['launched'] / meta['usd_per_hour'], 1)
                results.append(r)
                print(json.dumps(r), flush=True)
                (out / f'{day}-{o.type}-{o.apps_per_vcpu}-{numa}.json').write_text(json.dumps(r, indent=1) + '\n')
        else:
            lab.remote(st, 'bash /lab/bin/setup.sh >/lab/out/setup.log 2>&1 || tail -5 /lab/out/setup.log', stream=True)
            for mode in o.modes.split(','):
                if mode == 'process':
                    cmd = f'cd /lab/bin && {lab.phone_cpu_env()}python3 sizes_remote.py --n {o.n} 2>/lab/out/iso.log'
                else:
                    cmd = f'cd /lab/bin && python3 isolation_remote.py --mode {mode} --n {o.n} 2>/lab/out/iso.log'
                r = lab.remote(st, cmd, check=False).decode()
                try:
                    r = json.loads(r)
                except json.JSONDecodeError:
                    r = {'error': lab.remote(st, 'tail -c 1500 /lab/out/iso.log', check=False).decode()}
                r.update(meta, mode=mode)
                results.append(r)
                print(json.dumps(r), flush=True)
                (out / f'{day}-{o.type}-{mode}-n{o.n}.json').write_text(json.dumps(r, indent=1) + '\n')
    finally:
        state = confirm_down(lab.load(TARGET))
        print('terminated:', state)


if __name__ == '__main__':
    main()
