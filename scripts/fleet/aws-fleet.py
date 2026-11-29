#!/usr/bin/env python3
"""One owned, tagged, self-terminating EC2 host (x86-64, or Graviton with --arch arm64) for Sable runs.

Unlike scripts/aws-smoke.py (one scripted pass, then cleanup), this keeps the
host up between steps so the fleet sweep can be iterated, and reuses that
script's verified cleanup. Safety is the same:
  - SSH only from the caller's /32; fresh key pair and security group per run.
  - Hard timer: `shutdown -h +MINUTES` at boot with shutdown behavior
    `terminate` (default 85 minutes, refused above 90).
  - Every resource is tagged KeldRun=<token>; cleanup terminates by client token.
  - The payload is an allowlist of source files. It refuses any Mach-O or
    anything from artifacts/, so no SDK-linked binary or Apple file leaves the Mac.

  python3 scripts/fleet/aws-fleet.py launch [--type c7i.16xlarge] [--minutes 85] [--arch arm64]
  python3 scripts/fleet/aws-fleet.py push STATE
  python3 scripts/fleet/aws-fleet.py ssh STATE 'command'
  python3 scripts/fleet/aws-fleet.py pull STATE REMOTE_DIR LOCAL_DIR
  python3 scripts/fleet/aws-fleet.py cleanup STATE
"""
import argparse
import datetime
import importlib.util
import io
import ipaddress
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import time
import urllib.request
import uuid

ROOT = Path(__file__).resolve().parent.parent.parent
REGION = os.environ.get('AWS_REGION', 'us-east-1')
MACHO_MAGICS = {b'\xcf\xfa\xed\xfe', b'\xce\xfa\xed\xfe', b'\xca\xfe\xba\xbe', b'\xfe\xed\xfa\xcf', b'\xbe\xba\xfe\xca'}


def smoke():
    spec = importlib.util.spec_from_file_location('aws_smoke', ROOT / 'scripts/aws-smoke.py')
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def command(args, **kw):
    r = subprocess.run(args, capture_output=True, **kw)
    if r.returncode:
        sys.stderr.write(r.stderr.decode(errors='replace'))
        raise subprocess.CalledProcessError(r.returncode, args[:5], r.stdout, r.stderr)
    return r.stdout


def aws(*args):
    return json.loads(command(['aws', '--region', REGION, *args, '--output', 'json']))


def save(path, state):
    path.write_text(json.dumps(state, indent=2) + '\n')


def price(instance_type):
    filters = [('instanceType', instance_type), ('location', 'US East (N. Virginia)'), ('operatingSystem', 'Linux'),
               ('tenancy', 'Shared'), ('preInstalledSw', 'NA'), ('capacitystatus', 'Used')]
    args = ['aws', '--region', 'us-east-1', 'pricing', 'get-products', '--service-code', 'AmazonEC2', '--output', 'json', '--filters']
    args += [f'Type=TERM_MATCH,Field={k},Value={v}' for k, v in filters]
    item = json.loads(json.loads(command(args))['PriceList'][0])
    attrs = item['product']['attributes']
    usd = [d['pricePerUnit']['USD'] for t in item['terms']['OnDemand'].values() for d in t['priceDimensions'].values()][0]
    return {'on_demand_usd_per_hour': float(usd), 'vcpu': attrs['vcpu'], 'memory': attrs['memory'],
            'physical_processor': attrs.get('physicalProcessor'), 'gpu': attrs.get('gpu', 'none listed'), 'region': 'us-east-1'}


def ssh_base(state):
    p = Path(state['private'])
    return ['ssh', '-i', str(p / 'ssh-key'), '-o', 'StrictHostKeyChecking=accept-new', '-o', 'UserKnownHostsFile=' + str(p / 'known_hosts'),
            '-o', 'ConnectTimeout=5', '-o', 'ServerAliveInterval=30', 'ubuntu@' + state['address']]


def launch(o):
    if o.minutes > 90:
        sys.exit('refusing a timer above 90 minutes')
    token = str(uuid.uuid4())
    name = 'keld-fleet-' + token[:12]
    private = Path(os.environ.get('MAKO_THREAD_DATA_DIR', str(Path.home() / '.cache/keld-sable'))) / 'fleet' / name
    private.mkdir(parents=True, mode=0o700)
    path = private / 'state.json'
    state = {'token': token, 'name': name, 'region': REGION, 'private': str(private), 'instance_type': o.type,
             'timer_minutes': o.minutes, 'started_at': datetime.datetime.now(datetime.timezone.utc).isoformat()}
    save(path, state)
    print('State:', path, flush=True)
    try:
        state['price'] = price(o.type)
        vpc = aws('ec2', 'describe-vpcs', '--filters', 'Name=is-default,Values=true')['Vpcs'][0]['VpcId']
        subnets = aws('ec2', 'describe-subnets', '--filters', 'Name=vpc-id,Values=' + vpc, 'Name=default-for-az,Values=true')['Subnets']
        def public(sid):
            # Inbound SSH needs the subnet's default route to go to an internet gateway (not a NAT).
            tables = aws('ec2', 'describe-route-tables', '--filters', 'Name=association.subnet-id,Values=' + sid)['RouteTables']
            if not tables:
                tables = aws('ec2', 'describe-route-tables', '--filters', 'Name=vpc-id,Values=' + vpc, 'Name=association.main,Values=true')['RouteTables']
            return any(r.get('DestinationCidrBlock') == '0.0.0.0/0' and r.get('GatewayId', '').startswith('igw-') for t in tables for r in t['Routes'])
        subnets = sorted((s for s in subnets if s['MapPublicIpOnLaunch'] and (not o.az or s['AvailabilityZone'] == o.az)), key=lambda s: s['AvailabilityZone'])
        subnet = next(s['SubnetId'] for s in subnets if public(s['SubnetId']))
        state['subnet'] = subnet
        images = aws('ec2', 'describe-images', '--owners', '099720109477', '--filters',
                     'Name=name,Values=ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-' + ('arm64' if o.arch == 'arm64' else 'amd64') + '-server-*',
                     'Name=state,Values=available')['Images']
        image = max(images, key=lambda i: i['CreationDate'])
        state['image'] = image['Name']
        group = aws('ec2', 'create-security-group', '--group-name', name, '--description', 'Disposable Sable fleet test', '--vpc-id', vpc)['GroupId']
        state['group'] = group
        save(path, state)
        ip = urllib.request.urlopen('https://checkip.amazonaws.com', timeout=15).read().decode().strip()
        ipaddress.IPv4Address(ip)
        aws('ec2', 'authorize-security-group-ingress', '--group-id', group, '--protocol', 'tcp', '--port', '22', '--cidr', ip + '/32')
        command(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(private / 'ssh-key')])
        state['key_import_attempted'] = True
        save(path, state)
        aws('ec2', 'import-key-pair', '--key-name', name, '--public-key-material', 'fileb://' + str(private / 'ssh-key.pub'))
        user_data = private / 'user-data.sh'
        user_data.write_text(f"""#!/bin/bash
set -euxo pipefail
shutdown -h +{o.minutes}
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq build-essential clang curl ca-certificates python3-numpy python3-pil ffmpeg fonts-dejavu-core
curl --proto '=https' --tlsv1.2 -fsS https://sh.rustup.rs -o /tmp/sable-rustup.sh
sudo -iu ubuntu sh /tmp/sable-rustup.sh -y --profile minimal --default-toolchain 1.93.1
touch /tmp/sable-ready
""")
        tags = json.dumps([{'ResourceType': k, 'Tags': [{'Key': 'Name', 'Value': name}, {'Key': 'KeldRun', 'Value': token}]} for k in ['instance', 'volume']])
        inst = aws('ec2', 'run-instances', '--client-token', token, '--image-id', image['ImageId'], '--instance-type', o.type, '--count', '1',
                   '--subnet-id', subnet, '--security-group-ids', group, '--key-name', name, '--instance-initiated-shutdown-behavior', 'terminate',
                   '--metadata-options', 'HttpTokens=required', '--block-device-mappings',
                   json.dumps([{'DeviceName': image['RootDeviceName'], 'Ebs': {'VolumeSize': 40, 'VolumeType': 'gp3', 'DeleteOnTermination': True}}]),
                   '--tag-specifications', tags, '--user-data', 'file://' + str(user_data))['Instances'][0]
        state['instance'] = inst['InstanceId']
        state['launched_at'] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        save(path, state)
        print(f'Launched {o.type} {inst["InstanceId"]}; {o.minutes}-minute terminate timer; SSH limited to {ip}/32.', flush=True)
        deadline = time.monotonic() + 900
        while True:
            if time.monotonic() > deadline:
                raise TimeoutError('bootstrap exceeded 15 minutes')
            try:
                cur = aws('ec2', 'describe-instances', '--instance-ids', state['instance'])['Reservations'][0]['Instances'][0]
            except subprocess.CalledProcessError:
                time.sleep(5)
                continue
            if cur.get('PublicIpAddress'):
                state['address'] = cur['PublicIpAddress']
                state['cpu_options'] = cur.get('CpuOptions')
                save(path, state)
                if subprocess.run(ssh_base(state) + ['test -f /tmp/sable-ready'], capture_output=True).returncode == 0:
                    break
            time.sleep(5)
        print('Ready:', state['address'], flush=True)
    except BaseException:
        print('Launch failed; cleaning up', flush=True)
        smoke().cleanup(path)
        raise


def payload_files():
    tracked = command(['git', '-C', str(ROOT), 'ls-files', 'Cargo.toml', 'Cargo.lock', 'modules/sable/Cargo.toml', 'modules/sable/src',
                       'modules/sable/examples', 'modules/sable/fixtures/apps/FirstFrame', 'modules/sable/fixtures/dynamic-system.s',
                       'modules/sable/fixtures/objc-abi.s', 'modules/sable/fixtures/objc-runtime.s', 'modules/sable/fixtures/protocol-runtime.s',
                       'modules/sable/fixtures/super-runtime.s', 'modules/sable/fixtures/instance-runtime.s',
                       'scripts/build-firstframe.sh', 'scripts/firstframe-driver.py', 'modules/sable/fixtures/fp/hfa.c',
                       'modules/sable/fixtures/fp/hfa-expected.txt', 'scripts/build-fp.sh', 'scripts/check-fp.sh']).decode().split()
    fleet = sorted(str(p.relative_to(ROOT)) for p in (ROOT / 'scripts/fleet').rglob('*') if p.is_file() and '__pycache__' not in p.parts)
    files = tracked + fleet
    for rel in files:
        if rel.startswith('artifacts/') or rel.startswith('target/'):
            raise SystemExit('refusing to ship ' + rel)
        head = (ROOT / rel).read_bytes()[:4]
        if head in MACHO_MAGICS:
            raise SystemExit('refusing to ship a Mach-O: ' + rel)
    return files


def push(state):
    files = payload_files()
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode='w:gz') as tar:
        for rel in files:
            tar.add(ROOT / rel, arcname=rel)
    command(ssh_base(state) + ['rm -rf sable && mkdir -p sable && tar -xz -C sable'], input=buf.getvalue())
    manifest = Path(state['private']) / 'payload-files.txt'
    manifest.write_text('\n'.join(files) + '\n')
    print(f'Pushed {len(files)} source files (no Mach-O); list: {manifest}')


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='op', required=True)
    a = sub.add_parser('launch')
    a.add_argument('--type', default='c7i.16xlarge')
    a.add_argument('--minutes', type=int, default=85)
    a.add_argument('--az', help='availability zone, e.g. us-east-1b (default: first)')
    a.add_argument('--arch', choices=['x86_64', 'arm64'], default='x86_64', help='AMI architecture (arm64 for Graviton types)')
    for name in ['push', 'cleanup', 'info']:
        sub.add_parser(name).add_argument('state', type=Path)
    s = sub.add_parser('ssh')
    s.add_argument('state', type=Path)
    s.add_argument('cmd')
    q = sub.add_parser('pull')
    q.add_argument('state', type=Path)
    q.add_argument('remote')
    q.add_argument('local', type=Path)
    o = p.parse_args()
    if o.op == 'launch':
        return launch(o)
    state = json.loads(o.state.read_text())
    if o.op == 'push':
        push(state)
    elif o.op == 'ssh':
        sys.exit(subprocess.run(ssh_base(state) + [o.cmd]).returncode)
    elif o.op == 'pull':
        o.local.mkdir(parents=True, exist_ok=True)
        data = command(ssh_base(state) + ['tar -cz -C ' + o.remote + ' .'])
        with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as tar:
            tar.extractall(o.local, filter='data')
        print('Pulled', o.remote, '->', o.local)
    elif o.op == 'info':
        print(json.dumps(state, indent=2))
    elif o.op == 'cleanup':
        smoke().cleanup(o.state)


if __name__ == '__main__':
    main()
