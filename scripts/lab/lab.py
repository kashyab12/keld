#!/usr/bin/env python3
"""Sable's test lab on AWS: quiet, real servers for every performance, density
and correctness number. One command per action:

  lab up graviton|x86 [--type T] [--hours H]   Linux box with the cached data volume attached
  lab up graviton --clean                      a box with its own data volume that never held a
                                               macOS file (runtime, apps, agent, device-type
                                               plists only); --clean works with every command
  lab up graviton --name N ...                 a separate box `graviton-N` (its own tags and state) on
                                               a clone of the newest data-volume snapshot, deleted with
                                               the box; --name works with sync, bar, ssh and down too
  lab up mac                                   the EC2 Mac dedicated host (allocated once, kept)
  lab sync TARGET [--ref REF] [--apple]        push a commit (default main) and build it there;
                                               --apple also pushes the runtime, SDK and apps
                                               (--host-libs: also the Mac's libsystem dylibs,
                                               for comparisons; never to a --clean box)
  lab bar TARGET [--n 1,4,16,...]              the docs/bar.md suite -> evidence/lab/DATE-TARGET.md
  lab video [--target graviton]                Simulator-style grid video of concurrent apps
  lab ssh TARGET [CMD]                         a shell (or one command) on the box
  lab status                                   everything the lab owns, with prices
  lab down TARGET|all [--release-mac-host]     terminate; data volumes stay for next time

State, SSH keys and recovery data live in $LAB_HOME (default ~/.keld-lab), outside
Git, shared by every Fin on this Mac. Everything the lab creates is tagged
Owner=fin:lab and KeldLab=<role>; the lab never lists, changes or deletes anything
without those tags (the account also runs production).

Safety:
- Linux boxes get a hard timer: `shutdown -h +MIN` at boot with shutdown behaviour
  `terminate` (default 3 h, at most 8 h). `lab up` again on a running box extends it.
- SSH only from this machine's public /32, and only post-quantum (scripts/pq_ssh.py,
  docs/lab.md): ML-KEM key exchange and ML-DSA keys, with OpenSSH 10.6 (on a Mac,
  `brew install openssh`). The EC2 Mac host is the one stopgap: RSA keys over ML-KEM.
- Apple's runtime, SDK and SDK-built apps go only to these tagged boxes, on encrypted
  EBS volumes. Never to S3, AMIs, other accounts or Git. Evidence holds numbers only.
"""
import argparse
import contextlib
import datetime
import fcntl
import io
import ipaddress
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tarfile
import time
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import pq_ssh  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent.parent
HOME = Path(os.environ.get('LAB_HOME', Path.home() / '.keld-lab'))
REGION = os.environ.get('LAB_REGION', 'us-east-2')
AZ = os.environ.get('LAB_AZ', 'us-east-2a')
OWNER = 'fin:lab'
MACHO = {b'\xcf\xfa\xed\xfe', b'\xce\xfa\xed\xfe', b'\xca\xfe\xba\xbe', b'\xfe\xed\xfa\xcf', b'\xbe\xba\xfe\xca'}

TARGETS = {
    'graviton': {'arch': 'arm64', 'type': 'c8g.4xlarge', 'volume': 'data-arm64'},
    'x86': {'arch': 'x86_64', 'type': 'c7i.4xlarge', 'volume': 'data-x86_64'},
    # a second arm64 box (bare metal: KVM for microVM experiments), its volume restored from data-arm64's snapshot
    'metal': {'arch': 'arm64', 'type': 'c8g.metal-48xl', 'volume': 'data-arm64-b', 'snapshot_from': 'data-arm64'},
    # Boxes that never hold a macOS file: their own data volume, never made from a
    # snapshot, gets the runtime, the apps, the agent and device-type plists only
    # (docs/libsystem.md: Sable needs nothing else from Apple).
    'graviton-clean': {'arch': 'arm64', 'type': 'c8g.4xlarge', 'volume': 'data-arm64-clean', 'clean': True},
    'x86-clean': {'arch': 'x86_64', 'type': 'c7i.4xlarge', 'volume': 'data-x86_64-clean', 'clean': True},
    # the smallest arm64 bare metal (KVM) for microVM runs, clean like the others
    'metal-clean': {'arch': 'arm64', 'type': 'c7g.metal', 'volume': 'data-arm64-metal-clean', 'clean': True, 'snapshot_from': 'data-arm64-clean'},
    # the nightly runtime-version gate (scripts/lab/nightly.py): clean, and cloned
    # from its own last snapshot, which holds every iOS runtime it has seen, their
    # dyld caches and the toolchain, so a night copies only what is new
    'graviton-versions': {'arch': 'arm64', 'type': 'c8g.large', 'volume': 'data-arm64-versions', 'clean': True,
                          'allow_empty_named': True},
}
LINUX = list(TARGETS)
# Mac types in order of preference. The person accepted about $16-37/day;
# mac-m4pro ($47/day), m4max and m3ultra are above that and are not tried.
MAC_TYPES = ['mac2-m2pro.metal', 'mac-m4.metal', 'mac2-m2.metal', 'mac2.metal']
MAC_REGIONS = ['us-east-2', 'us-east-1', 'us-west-2']
DATA_GIB = 150

# On-demand $/hour (us-east-2 Linux; Mac: dedicated host, 24 h minimum). `lab status`
# prints these; refresh from the Pricing API with `lab prices`.
PRICE = {'c8g.large': 0.07948, 'c7g.metal': 2.312, 'c8g.metal-24xl': 3.829, 'c8g.metal-48xl': 7.657, 'c8g.4xlarge': 0.638, 'c8g.8xlarge': 1.276, 'c8g.16xlarge': 2.552, 'c8g.24xlarge': 3.829, 'c8g.48xlarge': 7.657,
         'c7i.4xlarge': 0.714, 'c7i.8xlarge': 1.428, 'c7i.16xlarge': 2.856, 'c7i.24xlarge': 4.284,
         'mac2-m2pro.metal': 1.56, 'mac-m4.metal': 1.23, 'mac2-m2.metal': 0.878, 'mac2.metal': 0.65, 'mac-m4pro.metal': 1.97}


def kind(box):
    """The TARGETS entry a box is: `graviton`, `graviton-clean`, or a named box
    `graviton-NAME` / `graviton-clean-NAME` -> the longest matching key."""
    keys = [k for k in TARGETS if box == k or box.startswith(k + '-')]
    return max(keys, key=len) if keys else box


def named(box):
    return box not in TARGETS


def log(*a):
    print(*a, file=sys.stderr, flush=True)


def run(args, input=None, check=True, quiet=False):
    r = subprocess.run(args, input=input, capture_output=True)
    if check and r.returncode:
        if not quiet:
            sys.stderr.write(r.stderr.decode(errors='replace'))
        raise subprocess.CalledProcessError(r.returncode, args[:6], r.stdout, r.stderr)
    return r.stdout


def aws(*args, region=None):
    out = run(['aws', '--region', region or REGION, *args, '--output', 'json'])
    return json.loads(out) if out.strip() else {}


def tags(role, extra=()):
    t = [{'Key': 'Name', 'Value': 'keld-lab-' + role}, {'Key': 'Owner', 'Value': OWNER}, {'Key': 'KeldLab', 'Value': role},
         {'Key': 'KeldRun', 'Value': 'keld-lab-' + role}]
    return t + list(extra)


def tagspec(kind, role):
    return json.dumps([{'ResourceType': k, 'Tags': tags(role)} for k in kind])


@contextlib.contextmanager
def locked(name):
    HOME.mkdir(mode=0o700, exist_ok=True)
    with open(HOME / f'{name}.lock', 'w') as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        yield


def state_path(target):
    return HOME / target / 'state.json'


def load(target):
    p = state_path(target)
    return json.loads(p.read_text()) if p.exists() else {}


def save(target, st):
    p = state_path(target)
    p.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    p.write_text(json.dumps(st, indent=2) + '\n')


def owned(filters, region=None):
    """Instances this lab owns (tag Owner=fin:lab), never anything else."""
    res = aws('ec2', 'describe-instances', '--filters', 'Name=tag:Owner,Values=' + OWNER,
              'Name=instance-state-name,Values=pending,running,stopping,stopped', *filters, region=region)
    return [i for r in res['Reservations'] for i in r['Instances']]


def my_ip():
    ip = urllib.request.urlopen('https://checkip.amazonaws.com', timeout=15).read().decode().strip()
    ipaddress.IPv4Address(ip)
    return ip


def network(role, region=None):
    """Default VPC, the public subnet in AZ, a lab security group open to this machine's /32, and a key."""
    region = region or REGION
    st = load('network-' + region)
    vpc = aws('ec2', 'describe-vpcs', '--filters', 'Name=is-default,Values=true', region=region)['Vpcs'][0]['VpcId']
    az = st.get('az_override') or (AZ if region == REGION else None)
    subs = aws('ec2', 'describe-subnets', '--filters', 'Name=vpc-id,Values=' + vpc, 'Name=default-for-az,Values=true', region=region)['Subnets']
    subnets = {s['AvailabilityZone']: s['SubnetId'] for s in subs if s['MapPublicIpOnLaunch']}
    name = 'keld-lab-' + role
    groups = aws('ec2', 'describe-security-groups', '--filters', 'Name=group-name,Values=' + name, 'Name=tag:Owner,Values=' + OWNER, region=region)['SecurityGroups']
    if groups:
        group = groups[0]['GroupId']
    else:
        group = aws('ec2', 'create-security-group', '--group-name', name, '--description', 'keld lab ' + role, '--vpc-id', vpc,
                    '--tag-specifications', tagspec(['security-group'], role), region=region)['GroupId']
    ip = my_ip() + '/32'
    perms = aws('ec2', 'describe-security-groups', '--group-ids', group, region=region)['SecurityGroups'][0]['IpPermissions']
    if not any(r['CidrIp'] == ip for p in perms for r in p.get('IpRanges', [])):
        aws('ec2', 'authorize-security-group-ingress', '--group-id', group, '--protocol', 'tcp', '--port', '22', '--cidr', ip, region=region)
    # Login keys (scripts/pq_ssh.py): ssh-mldsa44-ed25519 for the Linux boxes, delivered in
    # user-data because EC2 key pairs take only RSA and Ed25519; RSA-4096 for the Mac host
    # (the stopgap), as an EC2 key pair. The old Ed25519 `ssh-key` files are no longer used.
    keydir = HOME / ('keys-' + role)
    keydir.mkdir(mode=0o700, parents=True, exist_ok=True)
    stopgap = role == 'mac'
    key = keydir / ('rsa-key' if stopgap else 'mldsa-key')
    if not key.exists():
        pq_ssh.new_key(key, stopgap=stopgap)
    key_name = None
    if stopgap:
        key_name = name + '-rsa4096'
        have = aws('ec2', 'describe-key-pairs', '--filters', 'Name=key-name,Values=' + key_name, region=region)['KeyPairs']
        if not have:
            aws('ec2', 'import-key-pair', '--key-name', key_name, '--public-key-material', 'fileb://' + str(key) + '.pub',
                '--tag-specifications', tagspec(['key-pair'], role), region=region)
    return {'vpc': vpc, 'subnets': subnets, 'group': group, 'key_name': key_name, 'key': str(key)}


def ssh_args(st, tty=False):
    # The Mac host (ec2-user) runs Apple's sshd: the RSA stopgap (scripts/pq_ssh.py). Each box
    # has its own known_hosts, started fresh at launch, so a reused address never meets an old key.
    return [*pq_ssh.command(stopgap=st.get('user') == 'ec2-user'), '-i', st['key'], '-o', 'StrictHostKeyChecking=accept-new',
            '-o', 'UserKnownHostsFile=' + st.get('known_hosts', str(HOME / 'known_hosts')),
            '-o', 'ConnectTimeout=10', '-o', 'ServerAliveInterval=30', '-o', 'ServerAliveCountMax=10',
            *(['-t'] if tty else []), st['user'] + '@' + st['address']]


ENV = 'export RUSTUP_HOME=/lab/rustup CARGO_HOME=/lab/cargo CARGO_TARGET_DIR=/lab/target PATH=/lab/cargo/bin:$PATH LAB=/lab; '


def phone_cpu_env():
    """Forward explicit benchmark CPU settings across SSH and the Mac's VM boundary."""
    return ''.join(f'{k}={shlex.quote(os.environ[k])} ' for k in ('SABLE_PHONE_CPUS', 'SABLE_CPUS') if k in os.environ)


def remote(st, cmd, input=None, check=True, stream=False):
    full = (ENV if st.get('user') == 'ubuntu' else '') + cmd
    if stream:
        r = subprocess.run(ssh_args(st) + [full], input=input)
        if check and r.returncode:
            raise SystemExit(f'remote command failed ({r.returncode}): {cmd[:120]}')
        return r.returncode
    return run(ssh_args(st) + [full], input=input, check=check)


def wait_ssh(st, minutes=20, probe='true'):
    deadline = time.monotonic() + minutes * 60
    while time.monotonic() < deadline:
        if subprocess.run(ssh_args(st) + [probe], capture_output=True).returncode == 0:
            return
        time.sleep(10)
    raise TimeoutError(f'no SSH to {st["address"]} after {minutes} minutes')


# ---------------------------------------------------------------- Linux boxes

USER_DATA = """#!/bin/bash
set -x
shutdown -h +{minutes} "keld lab hard timer"
echo {minutes} > /run/lab-timer-minutes
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq build-essential clang lld curl ca-certificates rsync zstd python3-numpy python3-pil ffmpeg fonts-dejavu-core linux-tools-common sysstat
touch /run/lab-ready
"""


def data_volume(target):
    """The target's cached data volume (runtime, SDK, apps, toolchain, build cache): reuse it,
    or make it from the newest lab snapshot, or make it empty. Encrypted, tagged, kept."""
    base = TARGETS[kind(target)]['volume']
    # a named box never shares the live cached volume: it gets its own clone of the newest snapshot
    role = 'data-' + target if named(target) else base
    vols = aws('ec2', 'describe-volumes', '--filters', 'Name=tag:Owner,Values=' + OWNER, 'Name=tag:KeldLab,Values=' + role)['Volumes']
    vols = [v for v in vols if v['State'] in ('available', 'in-use', 'creating')]
    if vols:
        return vols[0]
    spec = TARGETS[kind(target)]
    snaps, source = [], None
    for r in [base] + ([spec['snapshot_from']] if spec.get('snapshot_from') else []):
        if not snaps:
            snaps = aws('ec2', 'describe-snapshots', '--owner-ids', 'self', '--filters', 'Name=tag:Owner,Values=' + OWNER,
                        'Name=tag:KeldLab,Values=' + r, 'Name=status,Values=completed')['Snapshots']
            source = r
    source_clean = source == base or any(v.get('clean') for v in TARGETS.values() if v['volume'] == source)
    if spec.get('clean') and not source_clean:
        snaps = []  # a clean volume can only restore a snapshot from a clean source
    elif named(target) and not snaps and not spec.get('allow_empty_named'):
        sys.exit(f'no completed {base} snapshot to clone for {target}: run `lab snapshot {kind(target)}` first')
    args = ['ec2', 'create-volume', '--availability-zone', AZ, '--volume-type', 'gp3', '--iops', '6000', '--throughput', '500',
            '--encrypted', '--tag-specifications', tagspec(['volume'], role)]
    if snaps:
        snap = max(snaps, key=lambda s: s['StartTime'])
        log(f'creating {role} from snapshot {snap["SnapshotId"]} ({snap["StartTime"]})')
        args += ['--snapshot-id', snap['SnapshotId'], '--size', str(max(DATA_GIB, snap['VolumeSize']))]
    else:
        log(f'creating an empty {role} volume ({DATA_GIB} GiB, encrypted)')
        args += ['--size', str(DATA_GIB)]
    v = aws(*args)
    run(['aws', '--region', REGION, 'ec2', 'wait', 'volume-available', '--volume-ids', v['VolumeId']])
    return aws('ec2', 'describe-volumes', '--volume-ids', v['VolumeId'])['Volumes'][0]


def up_linux(target, o):
    spec = TARGETS[kind(target)]
    itype = o.type or spec['type']
    minutes = int(o.hours * 60)
    if minutes > 8 * 60:
        sys.exit('refusing a timer above 8 hours')
    t0 = time.monotonic()
    with locked(target):
        st = load(target)
        live = owned(['Name=tag:KeldLab,Values=' + target])
        if live:
            inst = live[0]
            if itype != inst['InstanceType'] and o.type:
                sys.exit(f'{target} is already up as {inst["InstanceType"]}; `lab down {target}` first to change type')
            st.update(address=inst.get('PublicIpAddress'), instance=inst['InstanceId'])
            save(target, st)
            remote(st, f'sudo shutdown -c; sudo shutdown -h +{minutes} "keld lab hard timer"', check=False)
            log(f'{target} already up: {inst["InstanceId"]} {inst["InstanceType"]} {st["address"]}; timer reset to {minutes} min')
            return st
        net = network('linux')
        vol = data_volume(target)
        images = aws('ec2', 'describe-images', '--owners', '099720109477', '--filters',
                     'Name=name,Values=ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-' + ('arm64' if spec['arch'] == 'arm64' else 'amd64') + '-server-*',
                     'Name=state,Values=available')['Images']
        image = max(images, key=lambda i: i['CreationDate'])
        ud = HOME / target / 'user-data.sh'
        ud.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        pubkey = Path(net['key'] + '.pub').read_text()
        ud.write_text(USER_DATA.format(minutes=minutes).replace('touch /run/lab-ready', pq_ssh.server_bootstrap(pubkey) + 'touch /run/lab-ready'))
        known_hosts = HOME / target / 'known_hosts'
        known_hosts.unlink(missing_ok=True)
        token = f'keld-lab-{target}-{int(time.time())}'
        inst = aws('ec2', 'run-instances', '--client-token', token, '--image-id', image['ImageId'], '--instance-type', itype, '--count', '1',
                   '--subnet-id', net['subnets'][AZ], '--security-group-ids', net['group'],
                   '--instance-initiated-shutdown-behavior', 'terminate', '--metadata-options', 'HttpTokens=required',
                   '--block-device-mappings', json.dumps([{'DeviceName': image['RootDeviceName'],
                                                           'Ebs': {'VolumeSize': 40, 'VolumeType': 'gp3', 'Encrypted': True, 'DeleteOnTermination': True}}]),
                   '--tag-specifications', tagspec(['instance'], target), '--user-data', 'file://' + str(ud))['Instances'][0]
        st = {'target': target, 'instance': inst['InstanceId'], 'type': itype, 'arch': spec['arch'], 'user': 'ubuntu', 'key': net['key'], 'known_hosts': str(known_hosts),
              'volume': vol['VolumeId'], 'image': image['Name'], 'timer_minutes': minutes, 'client_token': token,
              'launched_at': datetime.datetime.now(datetime.timezone.utc).isoformat(), 'usd_per_hour': PRICE.get(itype)}
        save(target, st)
        log(f'launched {itype} {inst["InstanceId"]} in {AZ}; hard terminate timer {minutes} min')
        run(['aws', '--region', REGION, 'ec2', 'wait', 'instance-running', '--instance-ids', inst['InstanceId']])
        if vol.get('Attachments'):
            sys.exit(f'data volume {vol["VolumeId"]} is attached elsewhere: {vol["Attachments"]}')
        aws('ec2', 'attach-volume', '--volume-id', vol['VolumeId'], '--instance-id', inst['InstanceId'], '--device', '/dev/sdf')
        if named(target):
            # the clone goes with the box, whether `lab down` or the hard timer terminates it
            run(['aws', '--region', REGION, 'ec2', 'wait', 'volume-in-use', '--volume-ids', vol['VolumeId']])
            aws('ec2', 'modify-instance-attribute', '--instance-id', inst['InstanceId'], '--block-device-mappings',
                json.dumps([{'DeviceName': '/dev/sdf', 'Ebs': {'DeleteOnTermination': True}}]))
            st['volume_deleted_with_box'] = True
        cur = aws('ec2', 'describe-instances', '--instance-ids', inst['InstanceId'])['Reservations'][0]['Instances'][0]
        st['address'] = cur['PublicIpAddress']
        save(target, st)
        wait_ssh(st, 30 if 'metal' in itype else 10, 'test -f /run/lab-ready')
        serial = vol['VolumeId'].replace('-', '')
        remote(st, f"""set -e
dev=/dev/disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial}
for i in $(seq 60); do [ -e $dev ] && break; sleep 1; done
sudo blkid $dev >/dev/null || sudo mkfs.ext4 -q -L lab $dev
sudo mkdir -p /lab && sudo mount -o noatime $dev /lab && sudo chown ubuntu:ubuntu /lab
mkdir -p /lab/apple /lab/src /lab/target /lab/out
[ -x /lab/cargo/bin/cargo ] || {{ curl --proto '=https' --tlsv1.2 -fsS https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain 1.93.1 --component rustfmt,clippy >/dev/null; }}
""")
        st['ready_s'] = round(time.monotonic() - t0, 1)
        save(target, st)
        log(f'{target} ready in {st["ready_s"]} s: {st["address"]} ({itype}, ${PRICE.get(itype)}/h)')
        return st


def down_linux(target):
    with locked(target):
        st = load(target)
        live = owned(['Name=tag:KeldLab,Values=' + target])
        ids = [i['InstanceId'] for i in live]
        if not ids:
            log(f'{target}: nothing running')
            return
        for i in live:
            for b in i.get('BlockDeviceMappings', []):
                vid = b['Ebs']['VolumeId']
                if vid == st.get('volume') and not st.get('volume_deleted_with_box'):
                    with contextlib.suppress(Exception):
                        remote(st, 'sync; sudo umount /lab', check=False)
                    aws('ec2', 'detach-volume', '--volume-id', vid)
        aws('ec2', 'terminate-instances', '--instance-ids', *ids)
        run(['aws', '--region', REGION, 'ec2', 'wait', 'instance-terminated', '--instance-ids', *ids])
        st['terminated_at'] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        save(target, st)
        log(f'{target}: terminated {" ".join(ids)}; data volume {st.get("volume")} '
            + ('deleted with it' if st.get('volume_deleted_with_box') else 'kept'))


def snapshot(target):
    """Snapshot the data volume (encrypted, tagged) so another AZ or a lost volume restores fast."""
    st = load(target)
    role = TARGETS[kind(target)]['volume']
    s = aws('ec2', 'create-snapshot', '--volume-id', st['volume'], '--description', 'keld lab ' + role,
            '--tag-specifications', tagspec(['snapshot'], role))
    log(f'snapshot {s["SnapshotId"]} of {st["volume"]} started')
    old = aws('ec2', 'describe-snapshots', '--owner-ids', 'self', '--filters', 'Name=tag:Owner,Values=' + OWNER,
              'Name=tag:KeldLab,Values=' + role, 'Name=status,Values=completed')['Snapshots']
    return s['SnapshotId'], old


# ---------------------------------------------------------------- the Mac host

def up_mac(o):
    with locked('mac'):
        st = load('mac')
        host = None
        for region in MAC_REGIONS:
            hs = aws('ec2', 'describe-hosts', '--filter', 'Name=tag:Owner,Values=' + OWNER, 'Name=state,Values=available,pending', region=region)['Hosts']
            if hs:
                host, st['region'] = hs[0], region
                break
        if not host:
            attempts = HOME / 'mac' / 'capacity-attempts.log'
            attempts.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            for rounds in range(o.retries):
                for itype in MAC_TYPES:
                    for region in MAC_REGIONS:
                        azs = aws('ec2', 'describe-instance-type-offerings', '--location-type', 'availability-zone', '--filters',
                                  'Name=instance-type,Values=' + itype, region=region)['InstanceTypeOfferings']
                        for az in sorted(a['Location'] for a in azs):
                            r = subprocess.run(['aws', '--region', region, 'ec2', 'allocate-hosts', '--instance-type', itype, '--availability-zone', az,
                                                '--quantity', '1', '--auto-placement', 'off', '--tag-specifications', tagspec(['dedicated-host'], 'mac'),
                                                '--output', 'json'], capture_output=True, text=True)
                            line = f'{datetime.datetime.now(datetime.timezone.utc):%FT%TZ} {itype} {az}: ' + (r.stdout.strip().replace('\n', ' ') or r.stderr.strip().splitlines()[-1])
                            with open(attempts, 'a') as f:
                                f.write(line + '\n')
                            log(line)
                            if r.returncode == 0:
                                hid = json.loads(r.stdout)['HostIds'][0]
                                host = {'HostId': hid, 'AvailabilityZone': az, 'HostProperties': {'InstanceType': itype}}
                                st['region'] = region
                                break
                        if host:
                            break
                    if host:
                        break
                if host:
                    break
                time.sleep(300)
            if not host:
                sys.exit(f'no Mac capacity after {o.retries} rounds; attempts in {attempts}')
        region = st['region']
        itype = host['HostProperties']['InstanceType']
        st.update(host=host['HostId'], az=host['AvailabilityZone'], type=itype, usd_per_hour=PRICE.get(itype), user='ec2-user')
        live = owned(['Name=tag:KeldLab,Values=mac'], region=region)
        if live:
            st.update(instance=live[0]['InstanceId'], address=live[0].get('PublicIpAddress'))
        else:
            net = network('mac', region)
            image = max(aws('ec2', 'describe-images', '--owners', 'amazon', '--filters', 'Name=name,Values=amzn-ec2-macos-26*',
                            'Name=architecture,Values=arm64_mac', region=region)['Images'], key=lambda i: i['CreationDate'])
            inst = aws('ec2', 'run-instances', '--image-id', image['ImageId'], '--instance-type', itype, '--placement', 'HostId=' + host['HostId'],
                       '--subnet-id', net['subnets'][host['AvailabilityZone']], '--security-group-ids', net['group'], '--key-name', net['key_name'],
                       '--metadata-options', 'HttpTokens=required', '--block-device-mappings',
                       json.dumps([{'DeviceName': '/dev/sda1', 'Ebs': {'VolumeSize': 400, 'VolumeType': 'gp3', 'Iops': 6000, 'Throughput': 500,
                                                                       'Encrypted': True, 'DeleteOnTermination': True}}]),
                       '--tag-specifications', tagspec(['instance', 'volume'], 'mac'), region=region)['Instances'][0]
            st.update(instance=inst['InstanceId'], key=net['key'], image=image['Name'], known_hosts=str(HOME / 'mac' / 'known_hosts'))
            (HOME / 'mac' / 'known_hosts').unlink(missing_ok=True)  # a new instance has a new host key
            run(['aws', '--region', region, 'ec2', 'wait', 'instance-running', '--instance-ids', inst['InstanceId']])
            cur = aws('ec2', 'describe-instances', '--instance-ids', inst['InstanceId'], region=region)['Reservations'][0]['Instances'][0]
            st['address'] = cur['PublicIpAddress']
        st.setdefault('key', str(HOME / 'keys-mac' / 'rsa-key'))
        st.setdefault('known_hosts', str(HOME / 'mac' / 'known_hosts'))
        save('mac', st)
        log(f'Mac: {itype} host {st["host"]} in {st["az"]} (${st["usd_per_hour"]}/h, ${round(24 * st["usd_per_hour"], 2)}/day, 24 h minimum); '
            f'instance {st["instance"]} {st["address"]}')
        wait_ssh(st, 40)
        return st


# ---------------------------------------------------------------- sync and build

def source_tar(ref):
    sha = run(['git', '-C', str(ROOT), 'rev-parse', ref + '^{commit}']).decode().strip()
    files = run(['git', '-C', str(ROOT), 'ls-tree', '-r', '-z', '--name-only', sha]).decode().split('\0')
    buf = io.BytesIO()
    skipped = []
    with tarfile.open(fileobj=buf, mode='w:gz') as tar:
        for rel in filter(None, files):
            if rel.startswith(('artifacts/', 'target/')):
                continue
            tar.addfile(*blob(sha, rel, skipped))
    return sha, buf.getvalue(), skipped


_CAT = None


def blob(sha, rel, skipped):
    global _CAT
    if _CAT is None:
        _CAT = subprocess.Popen(['git', '-C', str(ROOT), 'cat-file', '--batch'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    _CAT.stdin.write(f'{sha}:{rel}\n'.encode())
    _CAT.stdin.flush()
    head = _CAT.stdout.readline().split()
    if head[1] != b'blob':
        _CAT.stdout.read(int(head[2]) + 1)
        return tarfile.TarInfo('.skip/' + rel), io.BytesIO()
    data = _CAT.stdout.read(int(head[2]))
    _CAT.stdout.read(1)
    info = tarfile.TarInfo(rel)
    info.size = len(data)
    info.mtime = time.time()  # newer than any earlier build, so cargo rebuilds what changed
    info.mode = 0o755 if data[:2] == b'#!' else 0o644
    return info, io.BytesIO(data)


def sync(target, o):
    st = load(target)
    if not st.get('address'):
        sys.exit(f'{target} is not up: run `lab up {target}`')
    sha, tar, skipped = source_tar(o.ref)
    L = '$HOME/lab' if target == 'mac' else '/lab'
    remote(st, f'mkdir -p {L} && rm -rf {L}/src.new && mkdir -p {L}/src.new && tar -xz -C {L}/src.new && rm -rf {L}/src.new/.skip {L}/src && mv {L}/src.new {L}/src && echo {sha} > {L}/src/.lab-sha', input=tar)
    log(f'{target}: pushed {o.ref} = {sha[:12]} ({len(tar) // 1024} KiB)')
    if getattr(o, 'apple', False):
        push_apple(target, st, o)
    if target != 'mac':
        t = time.monotonic()
        remote(st, 'cd /lab/src && cargo build --release --locked -p sable 2>&1 | tail -3 && ls -la /lab/target/release/sable', stream=True)
        log(f'{target}: built {sha[:12]} in {time.monotonic() - t:.0f} s')
    st['synced'] = {'ref': o.ref, 'sha': sha, 'at': datetime.datetime.now(datetime.timezone.utc).isoformat()}
    save(target, st)


def apple_sources():
    """Where this Mac keeps what Linux needs from Apple: the iOS runtime root, device types, the three
    macOS host libraries, the iPhoneSimulator SDK. The agent and apps are built from the Mac host."""
    dev = os.environ.get('DEVELOPER_DIR', '/Applications/Xcode.app/Contents/Developer')
    env = dict(os.environ, DEVELOPER_DIR=dev)
    d = json.loads(subprocess.run(['xcrun', 'simctl', 'list', '-j'], env=env, capture_output=True, check=True).stdout)
    rts = [r for r in d['runtimes'] if r['identifier'] == os.environ.get('LAB_RUNTIME', 'com.apple.CoreSimulator.SimRuntime.iOS-27-2')]
    rt = rts[0]
    types = [t['bundlePath'] for t in d['devicetypes'] if t.get('productFamily') in ('iPhone', 'iPad')]
    sdk = subprocess.run(['xcrun', '--sdk', 'iphonesimulator', '--show-sdk-path'], env=env, capture_output=True, text=True, check=True).stdout.strip()
    return {'runtime': rt['bundlePath'] + '/Contents/Resources/RuntimeRoot', 'build': rt['buildversion'], 'version': rt['version'],
            'devicetypes': types, 'sdk': sdk, 'hostlib': ['/usr/lib/system/libsystem_kernel.dylib', '/usr/lib/system/libsystem_platform.dylib',
                                                          '/usr/lib/system/libsystem_pthread.dylib']}


# Sable reads a device type's plists (capabilities.plist); its executable is a macOS
# CoreSimulator plug-in and stays on the Mac.
DEVICETYPE_EXCLUDE = ('Contents/MacOS', 'Contents/_CodeSignature')


def rsync_to(st, src, dest, label, compress=True, exclude=()):
    """rsync SRC (a directory or file) into DEST on the box: resumable, skips what is already there.
    Encrypted in transit (SSH) and at rest (EBS). Files this user cannot read (a few root-only
    directories in the runtime, none of which a simulator process opens) are reported and skipped."""
    t = time.monotonic()
    ssh = ' '.join(shlex.quote(a) for a in ssh_args(st)[:-1])
    remote(st, 'mkdir -p ' + shlex.quote(dest))
    r = subprocess.run(['rsync', '-a', '--partial', *(['-z'] if compress else []), *(f'--exclude=/*/{e}' for e in exclude), '-e', ssh, src,
                        st['user'] + '@' + st['address'] + ':' + dest], capture_output=True, text=True)
    errs = [l for l in r.stderr.splitlines() if l.strip()]
    denied = [l for l in errs if 'Permission denied' in l or 'Operation not permitted' in l]
    other = [l for l in errs if l not in denied and 'some files' not in l and 'error' not in l.lower()[:6]]
    if r.returncode not in (0, 23) or other:
        sys.stderr.write(r.stderr[-4000:])
        raise SystemExit(f'copy of {label} failed ({r.returncode})')
    log(f'{label}: {time.monotonic() - t:.0f} s' + (f' ({len(denied)} unreadable paths skipped)' if denied else ''))


def push_apple(target, st, o):
    """Copy Apple's runtime, device-type plists and SDK, then the agent and apps built on the
    Mac host, onto the box's encrypted data volume (/lab/apple). Only to lab boxes. The Mac's
    libsystem dylibs only with --host-libs (Sable has its own)."""
    if target == 'mac':
        return
    s = apple_sources()
    have = remote(st, 'cat /lab/apple/runtime/BUILD 2>/dev/null', check=False).decode().strip()
    if have != s['build'] or o.force:
        remote(st, 'rm -f /lab/apple/runtime/BUILD')
        rsync_to(st, s['runtime'], '/lab/apple/runtime/', f'iOS {s["version"]} ({s["build"]}) runtime root')
        remote(st, f'echo {s["build"]} > /lab/apple/runtime/BUILD; echo {s["version"]} > /lab/apple/runtime/VERSION')
    else:
        log(f'runtime {have} already on the volume')
    remote(st, 'mkdir -p /lab/apple/devicetypes /lab/apple/sdk')
    for p in s['devicetypes']:
        rsync_to(st, p, '/lab/apple/devicetypes/', 'device type ' + Path(p).name, exclude=DEVICETYPE_EXCLUDE)
    if getattr(o, 'host_libs', False):
        if TARGETS[kind(target)].get('clean'):
            sys.exit(f'{target} is a clean box: it never gets the macOS host libraries')
        remote(st, 'mkdir -p /lab/apple/hostlib')
        for p in s['hostlib']:
            rsync_to(st, p, '/lab/apple/hostlib/', 'macOS host library ' + Path(p).name)
    rsync_to(st, s['sdk'], '/lab/apple/sdk/', 'iPhoneSimulator SDK')
    built = HOME / 'apple-built'
    if built.exists():
        rsync_to(st, str(built) + '/', '/lab/apple/', 'agent, apps and Simulator references')
    else:
        log('no agent/apps yet: run `lab apps` (builds them on the Mac host)')


# ---------------------------------------------------------------- status

def status(o):
    rows = []
    for region in MAC_REGIONS:
        for i in owned([], region=region):
            role = next((t['Value'] for t in i.get('Tags', []) if t['Key'] == 'KeldLab'), '?')
            rows.append(f'instance  {region} {i["InstanceId"]} {role:9} {i["InstanceType"]:16} {i["State"]["Name"]:8} {i.get("PublicIpAddress", "-"):15} '
                        f'${PRICE.get(i["InstanceType"], "?")}/h since {i["LaunchTime"]}')
        for h in aws('ec2', 'describe-hosts', '--filter', 'Name=tag:Owner,Values=' + OWNER, region=region)['Hosts']:
            if h['State'] in ('released', 'released-permanent-failure'):
                continue
            t = h['HostProperties']['InstanceType']
            rows.append(f'mac host  {region} {h["HostId"]} {t} {h["State"]} {h["AvailabilityZone"]} allocated {h["AllocationTime"]} '
                        f'${PRICE.get(t)}/h = ${round(24 * PRICE.get(t, 0), 2)}/day (24 h minimum)')
        for v in aws('ec2', 'describe-volumes', '--filters', 'Name=tag:Owner,Values=' + OWNER, region=region)['Volumes']:
            role = next((t['Value'] for t in v.get('Tags', []) if t['Key'] == 'KeldLab'), '?')
            if role.startswith('data'):
                rows.append(f'volume    {region} {v["VolumeId"]} {role} {v["Size"]} GiB {v["State"]} encrypted={v["Encrypted"]}')
        for s in aws('ec2', 'describe-snapshots', '--owner-ids', 'self', '--filters', 'Name=tag:Owner,Values=' + OWNER, region=region)['Snapshots']:
            rows.append(f'snapshot  {region} {s["SnapshotId"]} {s["VolumeSize"]} GiB {s["State"]} {s["StartTime"]} encrypted={s["Encrypted"]}')
    print('\n'.join(rows) or 'the lab owns nothing')


def main():
    p = argparse.ArgumentParser(prog='lab', description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='op', required=True)
    u = sub.add_parser('up')
    u.add_argument('--clean', action='store_true', help='the target\'s clean box (no macOS files)')
    u.add_argument('target', choices=['graviton', 'x86', 'metal', 'mac'])
    u.add_argument('--type')
    u.add_argument('--hours', type=float, default=3)
    u.add_argument('--retries', type=int, default=6, help='Mac capacity rounds, 5 minutes apart')
    s = sub.add_parser('sync')
    s.add_argument('--clean', action='store_true', help='the target\'s clean box (no macOS files)')
    s.add_argument('target', choices=['graviton', 'x86', 'metal', 'mac'])
    s.add_argument('--ref', default='main')
    s.add_argument('--apple', action='store_true')
    s.add_argument('--force', action='store_true')
    s.add_argument('--host-libs', action='store_true', help='with --apple: also the Mac\'s libsystem dylibs (comparisons only)')
    b = sub.add_parser('bar')
    b.add_argument('--clean', action='store_true', help='the target\'s clean box (no macOS files)')
    b.add_argument('target', choices=['graviton', 'x86', 'metal', 'mac'])
    b.add_argument('--n', default='1,4,16,32,64')
    b.add_argument('--quick', action='store_true')
    b.add_argument('--ref', default='main', help='mac: the commit built in the VM')
    b.add_argument('--sim-sweep', default='1,2,4,6,8,10,12', help='mac: Ns for scripts/baselines/sim_baseline.py ("" skips it)')
    v = sub.add_parser('video')
    v.add_argument('--target', default='graviton')
    v.add_argument('--cells', type=int, default=12)
    v.add_argument('--seconds', type=int, default=20)
    x = sub.add_parser('ssh')
    x.add_argument('--clean', action='store_true', help='the target\'s clean box (no macOS files)')
    x.add_argument('target', choices=['graviton', 'x86', 'metal', 'mac'])
    x.add_argument('cmd', nargs=argparse.REMAINDER)
    d = sub.add_parser('down')
    d.add_argument('--clean', action='store_true', help='the target\'s clean box (no macOS files)')
    d.add_argument('target', choices=['graviton', 'x86', 'metal', 'mac', 'all'])
    d.add_argument('--release-mac-host', action='store_true', help='only when the person or the Apex says so')
    sub.add_parser('status')
    sn = sub.add_parser('snapshot')
    sn.add_argument('--clean', action='store_true', help='the target\'s clean box (no macOS files)')
    sn.add_argument('target', choices=['graviton', 'x86', 'metal'])
    ss = sub.add_parser('simsweep', help='mac: the Simulator sweep alone, each N under a hard timeout')
    ss.add_argument('--ns', default='1,2,4,6,8,10,12,14,16')
    ss.add_argument('--timeout', type=int, default=1800, help='seconds per N')
    ss.add_argument('--status', action='store_true', help='show the running sweep\'s progress')
    ap_ = sub.add_parser('apps')
    ap_.add_argument('--ref', default='main')
    ap_.add_argument('--target', help='copy to this box only, e.g. graviton-clean or graviton-NAME (default: every Linux box that is up)')
    ap_.add_argument('--no-build', action='store_true', help='copy what the Mac host built last')
    ap_.add_argument('--clean', action='store_true', help='with --target graviton or x86: its clean box')
    for sp in (u, s, b, x, d, sn, ap_):
        sp.add_argument('--name', help='Linux targets: a separate box TARGET-NAME with its own tags, state and cloned data volume')
    o = p.parse_args()
    if o.op == 'apps' and o.target and kind(o.target) not in TARGETS:
        sys.exit(f'--target {o.target}: not a Linux box (graviton, x86, their -clean boxes, or one with -NAME)')
    # `lab ssh graviton --clean --name N cmd`: the command is argparse.REMAINDER, which
    # swallows options after the target; take ours back before the command
    while o.op == 'ssh' and o.cmd[:1] in (['--clean'], ['--name']):
        if o.cmd[0] == '--clean':
            o.clean, o.cmd = True, o.cmd[1:]
        elif len(o.cmd) > 1:
            o.name, o.cmd = o.cmd[1], o.cmd[2:]
        else:
            break
    if o.op == 'ssh' and o.cmd and o.cmd[0].startswith('-'):
        # a misplaced flag would otherwise run the command on the base box
        sys.exit(f'lab ssh: {o.cmd[0]} after the target is not a box option (only --clean and --name are)')
    if getattr(o, 'clean', False):
        if getattr(o, 'target', None) is None or o.target not in ('graviton', 'x86'):
            sys.exit('--clean is for the Linux targets (graviton, x86)')
        o.target += '-clean'
    if getattr(o, 'name', None):
        if getattr(o, 'target', None) is None or o.target in ('mac', 'all') or not o.name.replace('_', '').isalnum():
            sys.exit('--name takes letters, digits and _ and works only with graviton or x86')
        o.target = f'{o.target}-{o.name}'
    if o.op == 'up':
        up_mac(o) if o.target == 'mac' else up_linux(o.target, o)
    elif o.op == 'sync':
        sync(o.target, o)
    elif o.op == 'ssh':
        st = load(o.target)
        if o.cmd:
            sys.exit(remote(st, ' '.join(o.cmd), stream=True, check=False))
        os.execvp('ssh', ssh_args(st, tty=True))
    elif o.op == 'status':
        status(o)
    elif o.op == 'snapshot':
        print(snapshot(o.target)[0])
    elif o.op == 'down':
        for t in (LINUX if o.target == 'all' else [o.target]):
            if t == 'mac':
                down_mac(o)
            else:
                down_linux(t)
        if o.target == 'all':
            down_mac(o)
    elif o.op == 'simsweep':
        sys.path.insert(0, str(Path(__file__).parent))
        import mac
        mac.sim_sweep(o, sys.modules[__name__])
    elif o.op in ('bar', 'video', 'apps'):
        import importlib
        sys.path.insert(0, str(Path(__file__).parent))
        mod = importlib.import_module({'bar': 'bar_suite', 'video': 'video', 'apps': 'mac'}[o.op])
        mod.main(o, sys.modules[__name__])


def down_mac(o):
    st = load('mac')
    if not st:
        return
    region = st['region']
    if not o.release_mac_host:
        log(f'Mac host {st.get("host")} stays allocated (${st.get("usd_per_hour")}/h, ${round(24 * (st.get("usd_per_hour") or 0), 2)}/day); '
            'pass --release-mac-host only when the person or the Apex says so')
        return
    live = owned(['Name=tag:KeldLab,Values=mac'], region=region)
    if live:
        aws('ec2', 'terminate-instances', '--instance-ids', *[i['InstanceId'] for i in live], region=region)
        run(['aws', '--region', region, 'ec2', 'wait', 'instance-terminated', '--instance-ids', *[i['InstanceId'] for i in live]])
    log('Mac instance terminated; the host can be released after its 24 h minimum and its scrubbing (pending) finishes:')
    r = subprocess.run(['aws', '--region', region, 'ec2', 'release-hosts', '--host-ids', st['host']], capture_output=True, text=True)
    log(r.stdout or r.stderr)


if __name__ == '__main__':
    main()
