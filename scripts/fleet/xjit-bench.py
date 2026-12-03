#!/usr/bin/env python3
"""ARM64->x86-64 translator benchmark on real EC2: c7i (x86-64) vs c7g (Graviton3).

  python3 scripts/fleet/xjit-bench.py run [--reps 5] [--output evidence/xjit/bench/RUN]
  python3 scripts/fleet/xjit-bench.py cleanup STATE.json [STATE.json ...]
  python3 scripts/fleet/xjit-bench.py report evidence/xjit/bench/RUN     # re-render README.md
  python3 scripts/fleet/xjit-bench.py remote --role x86|arm --reps N --out DIR   (runs on the instance)

`run` launches one c7i.large (Ubuntu 24.04 amd64) and one c7g.large (Ubuntu 24.04
arm64) in parallel. Each has its own key pair and security group (SSH from the
caller's /32 only), IMDSv2, a gp3 root volume deleted on termination,
instance-initiated shutdown = terminate and a `shutdown -h +MINUTES` timer set
as the first line of user data. Teardown runs in `finally` and ends with a
zero-leftover query (instances, volumes, security groups, key pairs) saved as
zero-leftover.json in the output directory.

Payload: `git archive HEAD` restricted to an allowlist (workspace manifests,
modules/sable/src, the xbench drivers/expected outputs, three original
freestanding Mach-O fixtures, this script) plus the open-source static aarch64
ELF files from artifacts/xjit-bench (scripts/build-xjit-bench.sh). Every
file is checked: any other Mach-O, anything under artifacts/ or target/, and
ELF files that are not static aarch64 executables are refused. No Apple
runtime, SDK or iphonesimulator build ever leaves this machine.

On c7g: each ELF natively, and the Mach-O fixtures with `sable run FILE native`.
On c7i: each ELF under qemu-aarch64 and `sable xjit FILE.elf` with
SABLE_XJIT_DISPATCH=cache and =exit; the Mach-O fixtures with `sable run FILE jit`
and `sable run FILE xjit`. Each (workload, engine) gets one untimed warm-up then
--reps timed samples; engines are interleaved in a seeded random order inside
each repetition. A failing command is recorded (exit code, stderr tail) and the
run continues. Wall time includes process start, loading and translation.
"""
import argparse
import concurrent.futures
import datetime
import hashlib
import importlib.util
import io
import ipaddress
import json
import os
from pathlib import Path
import random
import re
import shlex
import statistics
import subprocess
import sys
import tarfile
import threading
import time
import urllib.request
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import pq_ssh  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent.parent
REGION = os.environ.get('AWS_REGION', 'us-east-1')
WORKLOADS = ['coremark', 'zlib', 'json', 'atomics']
MACHO_FIXTURES = {  # original freestanding fixtures (see modules/sable/fixtures/README.md); no SDK, no dylibs
    'compute': 'modules/sable/fixtures/bin/compute.macho',
    'checksum': 'modules/sable/fixtures/bin/checksum.macho',
    'workload': 'modules/sable/fixtures/bin/workload.macho',
}
ALLOWLIST = ['Cargo.toml', 'Cargo.lock', 'modules/sable/Cargo.toml', 'modules/sable/src', 'modules/sable/fixtures/xbench',
             'scripts/fleet/xjit-bench.py', 'scripts/build-xjit-bench.sh', *MACHO_FIXTURES.values()]
MACHO_MAGICS = {b'\xcf\xfa\xed\xfe', b'\xce\xfa\xed\xfe', b'\xca\xfe\xba\xbe', b'\xfe\xed\xfa\xcf', b'\xbe\xba\xfe\xca'}
ROLES = {'x86': {'type': 'c7i.large', 'arch': 'amd64'}, 'arm': {'type': 'c7g.large', 'arch': 'arm64'}}
SEED = 0x5AB1E


# ---------------------------------------------------------------- shared helpers

def sha256(data):
    return hashlib.sha256(data).hexdigest()


def now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def keep_regex():
    lines = (ROOT / 'modules/sable/fixtures/xbench/coremark.keep').read_text().split('\n')
    return [re.compile(l) for l in lines if l]


def normalize(workload, text):
    """Timing-independent view of a workload's stdout (same rule as build-xjit-bench.sh)."""
    lines = text.split('\n')
    if lines and lines[-1] == '':
        lines.pop()
    if workload == 'coremark':
        pats = keep_regex()
        lines = [l for l in lines if any(p.search(l) for p in pats)]
    return '\n'.join(lines) + '\n'


# ---------------------------------------------------------------- remote runner (on the instance)

def imds(path):
    try:
        tok = urllib.request.urlopen(urllib.request.Request('http://169.254.169.254/latest/api/token', method='PUT',
                                     headers={'X-aws-ec2-metadata-token-ttl-seconds': '60'}), timeout=3).read().decode()
        return urllib.request.urlopen(urllib.request.Request('http://169.254.169.254/latest/meta-data/' + path,
                                      headers={'X-aws-ec2-metadata-token': tok}), timeout=3).read().decode()
    except Exception as e:  # noqa: BLE001 - recorded, not fatal
        return 'unavailable: ' + str(e)


def sh(cmd):
    r = subprocess.run(cmd, shell=True, capture_output=True, text=True)
    return (r.stdout + r.stderr).strip()


def sample(cmd, env_extra, timeout):
    env = dict(os.environ, **env_extra)
    started = time.perf_counter_ns()
    try:
        p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    except OSError as e:
        return dict(returncode=None, wall_seconds=0.0, error='spawn failed: ' + str(e), stdout=b'', stderr=b'')
    timer = threading.Timer(timeout, p.kill)
    timer.start()
    stdout, stderr = p.communicate()
    elapsed = (time.perf_counter_ns() - started) / 1e9
    timed_out = not timer.is_alive()
    timer.cancel()
    return dict(returncode=p.returncode, wall_seconds=elapsed, timed_out=timed_out, stdout=stdout, stderr=stderr)


def check_elf(workload, res, expected):
    if res['returncode'] != 0:
        return False
    return normalize(workload, res['stdout'].decode(errors='replace')) == expected


def check_macho(fixture, res):
    if res['returncode'] != 0:
        return False
    if fixture == 'checksum':
        return res['stdout'] == (50_000_005_000_000).to_bytes(8, 'little')
    if fixture == 'workload':
        return res['stdout'] == (0x8e65b49356b423fa).to_bytes(8, 'little')
    m = re.search(rb'x9=(\d+)', res['stderr'])
    return res['stdout'] == b'' and bool(m) and int(m.group(1)) == 50_000_005_000_000


def remote(o):
    out = Path(o.out)
    out.mkdir(parents=True, exist_ok=True)
    cargo = str(Path.home() / '.cargo/bin/cargo')
    info = dict(role=o.role, started_at=now(), instance_type=imds('instance-type'), instance_id=imds('instance-id'),
                availability_zone=imds('placement/availability-zone'), ami=imds('ami-id'),
                uname=sh('uname -a'), kernel=sh('uname -r'), os_release=sh('. /etc/os-release && echo "$PRETTY_NAME"'),
                lscpu=sh('lscpu'), cpu_model=sh("lscpu | sed -n 's/^Model name: *//p'"), nproc=sh('nproc'),
                memory=sh("free -m | sed -n 2p"), rustc=sh(str(Path.home() / '.cargo/bin/rustc') + ' -V'),
                clocksource=sh('cat /sys/devices/system/clocksource/clocksource0/current_clocksource'))
    if o.role == 'x86':
        info['qemu_version'] = sh('qemu-aarch64 --version')
        info['qemu_package'] = sh("dpkg-query -W -f='${Package} ${Version}\\n' qemu-user 2>/dev/null")
    print(json.dumps({k: v for k, v in info.items() if k != 'lscpu'}, indent=1), flush=True)

    t = time.monotonic()
    try:
        b = subprocess.run([cargo, 'build', '--release'], capture_output=True, text=True)
    except OSError as e:
        b = subprocess.CompletedProcess([cargo], 127, '', 'cargo unavailable: %s\n' % e)
    info['sable_build'] = dict(returncode=b.returncode, seconds=round(time.monotonic() - t, 1))
    (out / 'cargo-build.log').write_text(b.stdout + b.stderr)
    sable = 'target/release/sable'
    if b.returncode == 0:
        info['sable_sha256'] = sha256(Path(sable).read_bytes())
        info['sable_xjit_help'] = sh(sable + ' xjit 2>&1 | head -3')
    print('cargo build --release:', info['sable_build'], flush=True)

    elfs = {w: 'xbench-elf/%s.elf' % w for w in WORKLOADS}
    info['elf_sha256'] = {w: sha256(Path(p).read_bytes()) for w, p in elfs.items()}
    info['macho_sha256'] = {f: sha256(Path(p).read_bytes()) for f, p in MACHO_FIXTURES.items()}
    expected = {w: Path('modules/sable/fixtures/xbench/%s.expected' % w).read_text() for w in WORKLOADS}

    cases = []  # (suite, name, engine, cmd, env)
    for w in WORKLOADS:
        if o.role == 'arm':
            cases.append(('elf', w, 'native', [elfs[w]], {}))
        else:
            cases.append(('elf', w, 'qemu', ['qemu-aarch64', elfs[w]], {}))
            for mode in ['cache', 'exit']:
                cases.append(('elf', w, 'xjit-' + mode, [sable, 'xjit', elfs[w]], {'SABLE_XJIT_DISPATCH': mode}))
    for f, path in MACHO_FIXTURES.items():
        for engine in (['native'] if o.role == 'arm' else ['jit', 'xjit']):
            cases.append(('macho', f, 'sable-' + engine, [sable, 'run', path, engine], {}))
    (out / 'info.json').write_text(json.dumps(info, indent=2) + '\n')

    rng = random.Random(SEED + (o.role == 'arm'))
    journal = (out / 'samples.jsonl').open('a')
    skipped = set()

    def one(case, rep):
        suite, name, engine, cmd, env = case
        res = sample(cmd, env, o.timeout)
        ok = check_elf(name, res, expected[name]) if suite == 'elf' else check_macho(name, res)
        rec = dict(role=o.role, suite=suite, workload=name, engine=engine, rep=rep, cmd=' '.join(shlex.quote(c) for c in cmd),
                   env=env, returncode=res['returncode'], timed_out=res.get('timed_out', False), error=res.get('error'),
                   wall_seconds=round(res['wall_seconds'], 6), correct=ok, stdout_sha256=sha256(res['stdout']),
                   normalized_sha256=sha256(normalize(name, res['stdout'].decode(errors='replace')).encode()) if suite == 'elf' else None,
                   stdout_tail=None if ok else res['stdout'][-600:].decode(errors='replace'),
                   stderr_tail=res['stderr'][-600:].decode(errors='replace'), at=now())
        journal.write(json.dumps(rec) + '\n')
        journal.flush()
        print('%-4s %-6s %-9s %-11s rep=%-2s %8.3fs %s%s' % (o.role, suite, name, engine, rep, res['wall_seconds'],
              'ok' if ok else 'FAIL rc=%s' % res['returncode'], ' TIMEOUT' if rec['timed_out'] else ''), flush=True)
        return rec

    for case in cases:  # untimed warm-up; a timed-out engine is skipped for that workload
        if one(case, -1)['timed_out']:
            skipped.add(case[:3])
    for rep in range(o.reps):
        for w in WORKLOADS + list(MACHO_FIXTURES):
            group = [c for c in cases if c[1] == w and c[:3] not in skipped]
            rng.shuffle(group)
            for case in group:
                one(case, rep)
    info['finished_at'] = now()
    info['skipped_after_warmup_timeout'] = sorted('/'.join(s) for s in skipped)
    (out / 'info.json').write_text(json.dumps(info, indent=2) + '\n')
    print('remote done', flush=True)


# ---------------------------------------------------------------- report

def summarize(run_dir):
    run_dir = Path(run_dir)
    samples, infos = [], {}
    for role in ROLES:
        p = run_dir / role / 'samples.jsonl'
        if p.exists():
            samples += [json.loads(l) for l in p.read_text().splitlines() if l]
        if (run_dir / role / 'info.json').exists():
            infos[role] = json.loads((run_dir / role / 'info.json').read_text())
    groups = {}
    for s in samples:
        if s['rep'] >= 0:
            groups.setdefault((s['suite'], s['workload'], s['role'], s['engine']), []).append(s)
    stats = {}
    for key, recs in sorted(groups.items()):
        good = [r['wall_seconds'] for r in recs if r['correct']]
        stats['/'.join(key)] = dict(suite=key[0], workload=key[1], role=key[2], engine=key[3], samples=len(recs),
                                    correct=len(good), failures=len(recs) - len(good),
                                    median_seconds=statistics.median(good) if len(good) == len(recs) and good else None,
                                    min_seconds=min(good) if good else None, max_seconds=max(good) if good else None,
                                    output_sha256=sorted({r['normalized_sha256'] or r['stdout_sha256'] for r in recs if r['correct']}),
                                    first_failure=next(({k: r.get(k) for k in ['returncode', 'timed_out', 'error', 'stderr_tail']} for r in recs if not r['correct']), None))

    def med(suite, w, role, engine):
        s = stats.get('/'.join([suite, w, role, engine]))
        return s and s['median_seconds']

    def ratio(a, b):
        return round(a / b, 3) if a and b else None
    ratios = {}
    for w in WORKLOADS:
        native, qemu = med('elf', w, 'arm', 'native'), med('elf', w, 'x86', 'qemu')
        r = dict(qemu_over_native=ratio(qemu, native))
        for mode in ['xjit-cache', 'xjit-exit']:
            x = med('elf', w, 'x86', mode)
            r[mode + '_over_native'] = ratio(x, native)
            r['qemu_over_' + mode] = ratio(qemu, x)
        ratios[w] = r
    summary = dict(generated_at=now(), protocol='process wall time (start+load+translate+execute); median of correct timed samples; '
                   'a group with any failed sample has no median', instances={k: {f: v.get(f) for f in
                   ['instance_type', 'instance_id', 'availability_zone', 'cpu_model', 'nproc', 'kernel', 'os_release', 'rustc',
                    'qemu_version', 'qemu_package', 'sable_build', 'sable_sha256', 'elf_sha256', 'macho_sha256', 'clocksource',
                    'started_at', 'finished_at']} for k, v in infos.items()}, stats=stats, ratios=ratios)
    (run_dir / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')

    def fmt(x):
        return '%.3f' % x if x else '—'

    def cell(suite, w, role, engine):
        s = stats.get('/'.join([suite, w, role, engine]))
        if not s:
            return 'not run'
        if s['median_seconds'] is not None:
            return fmt(s['median_seconds']) + ' s'
        return 'FAIL %d/%d' % (s['failures'], s['samples'])
    lines = ['# xjit benchmark run `%s`' % run_dir.name, '',
             'Wall-clock seconds, median of the timed samples; process start, loading and translation included. '
             'Every sample\'s output is checked against `modules/sable/fixtures/xbench/*.expected` (ELF) or the fixture '
             'checksum (Mach-O). A cell reads FAIL n/m when n of m samples failed or were incorrect. Ratios > 1 mean the left '
             'side is slower.', '']
    for role, inf in infos.items():
        lines.append('- **%s**: %s `%s` in %s, %s vCPU, %s, kernel %s, %s%s' % (
            role, inf.get('instance_type'), inf.get('cpu_model'), inf.get('availability_zone'), inf.get('nproc'),
            inf.get('os_release'), inf.get('kernel'), inf.get('rustc'),
            ('; ' + inf['qemu_version'].splitlines()[0]) if inf.get('qemu_version') else ''))
    lines += ['', '## aarch64 Linux ELF workloads', '',
              '| workload | native c7g | qemu-user c7i | xjit cache c7i | xjit exit c7i | qemu / native | xjit cache / native | qemu / xjit cache | qemu / xjit exit |',
              '|---|---|---|---|---|---|---|---|---|']
    for w in WORKLOADS:
        r = ratios[w]
        lines.append('| %s | %s | %s | %s | %s | %s | %s | %s | %s |' % (
            w, cell('elf', w, 'arm', 'native'), cell('elf', w, 'x86', 'qemu'), cell('elf', w, 'x86', 'xjit-cache'),
            cell('elf', w, 'x86', 'xjit-exit'), fmt(r['qemu_over_native']), fmt(r['xjit-cache_over_native']),
            fmt(r['qemu_over_xjit-cache']), fmt(r['qemu_over_xjit-exit'])))
    lines += ['', '## Original Mach-O fixtures (`sable run FILE ENGINE`)', '',
              '| fixture | native c7g | jit c7i | xjit c7i |', '|---|---|---|---|']
    for f in MACHO_FIXTURES:
        lines.append('| %s | %s | %s | %s |' % (f, cell('macho', f, 'arm', 'sable-native'), cell('macho', f, 'x86', 'sable-jit'),
                                                 cell('macho', f, 'x86', 'sable-xjit')))
    fails = [s for s in stats.values() if s['failures']]
    if fails:
        lines += ['', '## Failures', '']
        for s in fails:
            ff = s['first_failure']
            tail = (ff['error'] or ff['stderr_tail'] or '').strip().splitlines()
            lines.append('- %s %s on %s: %d/%d failed; rc=%s%s; stderr: `%s`' % (
                s['workload'], s['engine'], s['role'], s['failures'], s['samples'], ff['returncode'],
                ' (timeout)' if ff['timed_out'] else '', (tail[-1] if tail else '')[:200].replace('`', "'")))
    lines += ['', 'Files: `summary.json` (medians, ratios, instance details), `{x86,arm}/samples.jsonl` (every sample), '
              '`{x86,arm}/info.json` (lscpu, versions), `payload-manifest.json`, `zero-leftover.json`.', '']
    (run_dir / 'README.md').write_text('\n'.join(lines))
    return summary


# ---------------------------------------------------------------- controller (this machine)

def command(args, **kw):
    r = subprocess.run(args, capture_output=True, **kw)
    if r.returncode:
        sys.stderr.write(r.stderr.decode(errors='replace'))
        raise subprocess.CalledProcessError(r.returncode, args[:6], r.stdout, r.stderr)
    return r.stdout


def aws(*args):
    return json.loads(command(['aws', '--region', REGION, *args, '--output', 'json']))


def smoke():
    spec = importlib.util.spec_from_file_location('aws_smoke', ROOT / 'scripts/aws-smoke.py')
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def save(path, state):
    Path(path).write_text(json.dumps(state, indent=2) + '\n')


def check_static_aarch64(data, name):
    if data[:4] != b'\x7fELF' or data[4] != 2 or data[5] != 1:
        raise SystemExit(name + ': not a 64-bit little-endian ELF')
    if int.from_bytes(data[16:18], 'little') != 2 or int.from_bytes(data[18:20], 'little') != 183:
        raise SystemExit(name + ': not an ET_EXEC aarch64 ELF')
    phoff, phentsize, phnum = int.from_bytes(data[32:40], 'little'), int.from_bytes(data[54:56], 'little'), int.from_bytes(data[56:58], 'little')
    for i in range(phnum):
        if int.from_bytes(data[phoff + i * phentsize:phoff + i * phentsize + 4], 'little') in (2, 3):  # PT_DYNAMIC, PT_INTERP
            raise SystemExit(name + ': not static')


def build_payload(evidence):
    head = command(['git', '-C', str(ROOT), 'rev-parse', 'HEAD']).decode().strip()
    dirty = command(['git', '-C', str(ROOT), 'status', '--porcelain', '--', *ALLOWLIST]).decode().strip()
    if dirty:
        print('warning: uncommitted changes in shipped paths are NOT shipped (git archive HEAD):\n' + dirty, flush=True)
    tar_bytes = command(['git', '-C', str(ROOT), 'archive', '--format=tar', 'HEAD', '--', *ALLOWLIST])
    src = tarfile.open(fileobj=io.BytesIO(tar_bytes))
    buf = io.BytesIO()
    manifest = {'git_head': head, 'files': {}, 'elf': {}}
    with tarfile.open(fileobj=buf, mode='w:gz') as out:
        for m in src.getmembers():
            if m.name.startswith(('artifacts/', 'target/')):
                raise SystemExit('refusing to ship ' + m.name)
            data = src.extractfile(m).read() if m.isfile() else None
            if data is not None:
                if data[:4] in MACHO_MAGICS and m.name not in MACHO_FIXTURES.values():
                    raise SystemExit('refusing to ship a Mach-O outside the original fixture allowlist: ' + m.name)
                manifest['files'][m.name] = sha256(data)
                out.addfile(m, io.BytesIO(data))
            else:
                out.addfile(m)
        for w in WORKLOADS:
            p = ROOT / 'artifacts/xjit-bench' / (w + '.elf')
            if not p.exists():
                raise SystemExit('missing %s: run bash scripts/build-xjit-bench.sh first' % p)
            data = p.read_bytes()
            check_static_aarch64(data, str(p))
            info = tarfile.TarInfo('xbench-elf/%s.elf' % w)
            info.size, info.mode, info.mtime = len(data), 0o755, 0
            out.addfile(info, io.BytesIO(data))
            manifest['elf'][w + '.elf'] = sha256(data)
    tc = ROOT / 'artifacts/xjit-bench/toolchain.txt'
    manifest['elf_toolchain'] = tc.read_text().splitlines() if tc.exists() else None
    manifest['payload_sha256'] = sha256(buf.getvalue())
    (evidence / 'payload-manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print('Payload: git %s, %d files + %d ELF, sha256 %s' % (head[:12], len(manifest['files']), len(manifest['elf']),
                                                             manifest['payload_sha256'][:16]), flush=True)
    return buf.getvalue()


def ssh_base(state):
    p = Path(state['private'])
    return ['ssh', *pq_ssh.options(), '-i', str(p / 'ssh-key'), '-o', 'StrictHostKeyChecking=accept-new', '-o', 'UserKnownHostsFile=' + str(p / 'known_hosts'),
            '-o', 'ConnectTimeout=5', '-o', 'ServerAliveInterval=30', '-o', 'BatchMode=yes', 'ubuntu@' + state['address']]


def user_data(role, minutes):
    qemu = ' qemu-user' if role == 'x86' else ''
    return f"""#!/bin/bash
set -euxo pipefail
shutdown -h +{minutes}
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq build-essential curl ca-certificates python3{qemu}
curl --proto '=https' --tlsv1.2 -fsS https://sh.rustup.rs -o /tmp/sable-rustup.sh
sudo -iu ubuntu sh /tmp/sable-rustup.sh -y --profile minimal --default-toolchain 1.93.1
touch /tmp/sable-ready
"""


def launch(role, run_name, minutes, ip, states, private_root):
    spec = ROLES[role]
    token = str(uuid.uuid4())
    name = 'keld-xjit-%s-%s' % (role, token[:8])
    private = private_root / name
    private.mkdir(parents=True, mode=0o700)
    path = private / 'state.json'
    state = {'token': token, 'name': name, 'region': REGION, 'private': str(private), 'role': role, 'run': run_name,
             'instance_type': spec['type'], 'timer_minutes': minutes, 'started_at': now()}
    save(path, state)
    states[role] = path
    print('[%s] private state: %s' % (role, path), flush=True)
    vpc = aws('ec2', 'describe-vpcs', '--filters', 'Name=is-default,Values=true')['Vpcs'][0]['VpcId']
    subnets = aws('ec2', 'describe-subnets', '--filters', 'Name=vpc-id,Values=' + vpc, 'Name=default-for-az,Values=true')['Subnets']
    offered = {o['Location'] for o in aws('ec2', 'describe-instance-type-offerings', '--location-type', 'availability-zone',
                                         '--filters', 'Name=instance-type,Values=' + spec['type'])['InstanceTypeOfferings']}
    subnets = sorted((s for s in subnets if s['MapPublicIpOnLaunch'] and s['AvailabilityZone'] in offered), key=lambda s: s['AvailabilityZone'])

    def public(sid):  # inbound SSH needs the default route to go to an internet gateway, not a NAT
        tables = aws('ec2', 'describe-route-tables', '--filters', 'Name=association.subnet-id,Values=' + sid)['RouteTables']
        if not tables:
            tables = aws('ec2', 'describe-route-tables', '--filters', 'Name=vpc-id,Values=' + vpc, 'Name=association.main,Values=true')['RouteTables']
        return any(r.get('DestinationCidrBlock') == '0.0.0.0/0' and r.get('GatewayId', '').startswith('igw-') for t in tables for r in t['Routes'])
    subnet = next(s['SubnetId'] for s in subnets if public(s['SubnetId']))
    images = aws('ec2', 'describe-images', '--owners', '099720109477', '--filters',
                 'Name=name,Values=ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-%s-server-*' % spec['arch'], 'Name=state,Values=available')['Images']
    image = max(images, key=lambda i: i['CreationDate'])
    state.update(subnet=subnet, image=image['Name'], image_id=image['ImageId'])
    group = aws('ec2', 'create-security-group', '--group-name', name, '--description', 'Disposable Sable xjit benchmark', '--vpc-id', vpc)['GroupId']
    state['group'] = group
    save(path, state)
    aws('ec2', 'authorize-security-group-ingress', '--group-id', group, '--protocol', 'tcp', '--port', '22', '--cidr', ip + '/32')
    command(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(private / 'ssh-key')])
    state['key_import_attempted'] = True
    save(path, state)
    aws('ec2', 'import-key-pair', '--key-name', name, '--public-key-material', 'fileb://' + str(private / 'ssh-key.pub'))
    (private / 'user-data.sh').write_text(user_data(role, minutes))
    tags = json.dumps([{'ResourceType': k, 'Tags': [{'Key': 'Name', 'Value': name}, {'Key': 'KeldRun', 'Value': token},
                                                    {'Key': 'KeldPurpose', 'Value': 'xjit-bench'}]} for k in ['instance', 'volume']])
    inst = aws('ec2', 'run-instances', '--client-token', token, '--image-id', image['ImageId'], '--instance-type', spec['type'], '--count', '1',
               '--subnet-id', subnet, '--security-group-ids', group, '--key-name', name, '--instance-initiated-shutdown-behavior', 'terminate',
               '--metadata-options', 'HttpTokens=required,HttpEndpoint=enabled', '--block-device-mappings',
               json.dumps([{'DeviceName': image['RootDeviceName'], 'Ebs': {'VolumeSize': 16, 'VolumeType': 'gp3', 'DeleteOnTermination': True}}]),
               '--tag-specifications', tags, '--user-data', 'file://' + str(private / 'user-data.sh'))['Instances'][0]
    state['instance'] = inst['InstanceId']
    state['launched_at'] = now()
    save(path, state)
    print('[%s] launched %s %s; %d-minute terminate timer; SSH from %s/32 only' % (role, spec['type'], inst['InstanceId'], minutes, ip), flush=True)
    deadline = time.monotonic() + 900
    while True:
        if time.monotonic() > deadline:
            raise TimeoutError(role + ': bootstrap exceeded 15 minutes')
        try:
            cur = aws('ec2', 'describe-instances', '--instance-ids', state['instance'])['Reservations'][0]['Instances'][0]
        except subprocess.CalledProcessError:
            time.sleep(5)
            continue
        if cur.get('PublicIpAddress'):
            state['address'] = cur['PublicIpAddress']
            save(path, state)
            if subprocess.run(ssh_base(state) + ['test -f /tmp/sable-ready'], capture_output=True).returncode == 0:
                break
        time.sleep(5)
    print('[%s] ready at %s' % (role, state['address']), flush=True)
    return state


def execute(role, state, payload, reps, timeout, evidence):
    ssh = ssh_base(state)
    command(ssh + ['rm -rf sable && mkdir -p sable && tar -xz -C sable'], input=payload)
    log = (evidence / role / 'remote.log')
    log.parent.mkdir(parents=True, exist_ok=True)
    remote_cmd = 'cd sable && python3 scripts/fleet/xjit-bench.py remote --role %s --reps %d --timeout %d --out results' % (role, reps, timeout)
    with log.open('wb') as f:
        rc = subprocess.run(ssh + [remote_cmd], stdout=f, stderr=subprocess.STDOUT, timeout=60 * 60).returncode
    data = command(ssh + ['tar -cz -C sable/results .'])
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as tar:
        tar.extractall(evidence / role, filter='data')
    print('[%s] remote run exit %d; results pulled' % (role, rc), flush=True)
    if rc:
        raise RuntimeError('%s remote run exited %d (see %s)' % (role, rc, log))


def zero_leftover(states):
    receipt = {'queried_at': now(), 'region': REGION, 'runs': {}}
    for role, path in states.items():
        st = json.loads(Path(path).read_text())
        every = aws('ec2', 'describe-instances', '--filters', 'Name=client-token,Values=' + st['token'])
        receipt['runs'][role] = {
            'name': st['name'], 'instance': st.get('instance'),
            'instance_states': {i['InstanceId']: i['State']['Name'] for r in every['Reservations'] for i in r['Instances']},
            'active_instances': sum(1 for r in every['Reservations'] for i in r['Instances'] if i['State']['Name'] != 'terminated'),
            'volumes': len(aws('ec2', 'describe-volumes', '--filters', 'Name=tag:KeldRun,Values=' + st['token'])['Volumes']),
            'security_groups': len(aws('ec2', 'describe-security-groups', '--filters', 'Name=group-name,Values=' + st['name'])['SecurityGroups']),
            'key_pairs': len(aws('ec2', 'describe-key-pairs', '--filters', 'Name=key-name,Values=' + st['name'])['KeyPairs']),
            'cleanup_receipt': st.get('cleanup')}
    tagged = aws('ec2', 'describe-instances', '--filters', 'Name=tag:KeldPurpose,Values=xjit-bench',
                 'Name=instance-state-name,Values=pending,running,stopping,stopped,shutting-down')
    receipt['any_active_xjit_bench_instances'] = sum(len(r['Instances']) for r in tagged['Reservations'])
    receipt['zero'] = receipt['any_active_xjit_bench_instances'] == 0 and all(
        r['active_instances'] == 0 and r['volumes'] == 0 and r['security_groups'] == 0 and r['key_pairs'] == 0 for r in receipt['runs'].values())
    return receipt


def run(o):
    if o.minutes > 120:
        sys.exit('refusing a timer above 120 minutes')
    run_name = o.output.name if o.output else datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    evidence = o.output or ROOT / 'evidence/xjit/bench' / run_name
    if evidence.exists():
        sys.exit('refusing to overwrite ' + str(evidence))
    evidence.mkdir(parents=True)
    payload = build_payload(evidence)
    private_root = Path(os.environ.get('MAKO_THREAD_DATA_DIR', str(Path.home() / '.cache/keld-sable'))) / 'xjit-bench'
    private_root.mkdir(parents=True, exist_ok=True)
    ip = urllib.request.urlopen('https://checkip.amazonaws.com', timeout=15).read().decode().strip()
    ipaddress.IPv4Address(ip)
    states, errors = {}, []
    t0 = time.monotonic()
    try:
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            def both(role):
                st = launch(role, run_name, o.minutes, ip, states, private_root)
                execute(role, st, payload, o.reps, o.timeout, evidence)
            futures = {pool.submit(both, role): role for role in ROLES}
            for fut in concurrent.futures.as_completed(futures):
                try:
                    fut.result()
                except Exception as e:  # noqa: BLE001 - keep the other role's results, report at the end
                    errors.append('%s: %r' % (futures[fut], e))
                    print('[%s] ERROR %r' % (futures[fut], e), flush=True)
    finally:
        receipts = {}
        for role, path in states.items():
            try:
                receipts[role] = smoke().cleanup(Path(path))
            except Exception as e:  # noqa: BLE001
                errors.append('cleanup %s: %r' % (role, e))
                print('CLEANUP FAILED for %s; rerun: python3 scripts/fleet/xjit-bench.py cleanup %s' % (role, path), flush=True)
        leftover = zero_leftover(states)
        leftover['elapsed_minutes'] = round((time.monotonic() - t0) / 60, 1)
        (evidence / 'zero-leftover.json').write_text(json.dumps(leftover, indent=2) + '\n')
        print('Zero-leftover query:', json.dumps({k: leftover[k] for k in ['zero', 'any_active_xjit_bench_instances']}), flush=True)
    summarize(evidence)
    print('Report:', evidence / 'README.md')
    if errors:
        sys.exit('completed with errors: ' + '; '.join(errors))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='op', required=True)
    r = sub.add_parser('run')
    r.add_argument('--reps', type=int, default=5)
    r.add_argument('--minutes', type=int, default=90, help='in-guest shutdown (= terminate) timer')
    r.add_argument('--timeout', type=int, default=300, help='per-sample timeout in seconds')
    r.add_argument('--output', type=Path)
    c = sub.add_parser('cleanup')
    c.add_argument('states', type=Path, nargs='+')
    rp = sub.add_parser('report')
    rp.add_argument('dir', type=Path)
    m = sub.add_parser('remote')
    m.add_argument('--role', choices=list(ROLES), required=True)
    m.add_argument('--reps', type=int, default=5)
    m.add_argument('--timeout', type=int, default=300)
    m.add_argument('--out', required=True)
    o = p.parse_args()
    if o.op == 'run':
        if o.reps < 5:
            p.error('at least 5 repetitions')
        run(o)
    elif o.op == 'cleanup':
        for s in o.states:
            smoke().cleanup(s)
    elif o.op == 'report':
        print(json.dumps(summarize(o.dir)['ratios'], indent=2))
    elif o.op == 'remote':
        remote(o)


if __name__ == '__main__':
    main()
