#!/usr/bin/env python3
"""The nightly runtime-version gate, run where the lab runs (the lab's AWS
profile and ~/.keld-lab state; a laptop, the GitHub Actions job, or cron).

  python3 scripts/lab/nightly.py [--ref REF] [--keep] [--issue] [--no-new] [--only BUILD,...]

1. The Mac host (lab's EC2 Mac): sync REF, build the agent and apps, list the
   installed iOS runtimes, and look for runtimes Apple publishes that are not
   installed (Apple's simulator index, then `xcodebuild -downloadPlatform iOS
   -buildVersion V -architectureVariant arm64` for each candidate: what it
   fetches is installed and qualified tonight).
2. A clean two-vCPU graviton-versions-nightly from the last completed versions
   snapshot, or an empty volume on the first night. Build REF there.
3. Per runtime: the oracle on the Mac host (scripts/version-matrix.sh --phase
   oracle on a device of its own), the runtime, its Mac-built dyld cache and
   the row copied to the Graviton over the VPC (reuse cached runtimes and
   dyld caches), and Sable's half there
   (scripts/matrix-sable.sh). Then every runtime through sabled
   (scripts/lab/versions_remote.sh).
4. scripts/matrix-report.py writes evidence/versions/nightly/<date>.{md,json}
   and latest.json (numbers only) and finds regressions against the previous
   latest.json; new runtimes get scripts/qualify-report.py's verdict.
5. The Graviton is terminated (unless --keep). With --issue, a regression
   opens a GitHub issue (`gh issue create`, the caller's token).

Exit status: 0 no regressions, 1 regressions, 2 the gate could not run.
Apple's files go only to the lab's tagged machines; evidence holds numbers.
"""
import argparse
import datetime
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tarfile
import io
import tempfile
import time
import urllib.request

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
import lab  # noqa: E402
import mac  # noqa: E402

NAME = 'nightly'
BOX = f'graviton-versions-{NAME}'  # lab.py TARGETS['graviton-versions']: cloned from its last snapshot
INDEX = 'https://devimages-cdn.apple.com/downloads/xcode/simulators/index2.dvtdownloadableindex'
EVIDENCE = ROOT / 'evidence' / 'versions' / 'nightly'
NIGHT = '~/lab/nightly'
PREFERRED_DEVICE = 'iPhone 15 Pro'
PREFERRED_PAD = 'iPad Pro 11-inch (M4)'


class Opts:
    def __init__(self, **kw):
        self.__dict__.update(type=None, hours=4, retries=1, apple=False, **kw)


def keep_runtimes(lst):
    """Snapshot the box's volume (its runtimes, dyld caches and toolchain) for the
    next night, after clearing tonight's rows; drop all but the newest older one."""
    lab.remote(lst, 'rm -rf /lab/nightly /tmp/sable-* && sync', check=False)
    sid, old = lab.snapshot(BOX)
    for s in sorted(old, key=lambda x: x['StartTime'])[:-1]:
        lab.aws('ec2', 'delete-snapshot', '--snapshot-id', s['SnapshotId'])
        lab.log(f'deleted old runtime snapshot {s["SnapshotId"]}')
    return sid


def tested_versions():
    """loader::TESTED: the (major, minor) versions in the tested matrix."""
    src = (ROOT / 'modules/sable/src/darwin/loader.rs').read_text()
    m = re.search(r'pub const TESTED: &\[\(u32, u32\)\] = &\[(.*?)\];', src, re.S)
    return {tuple(map(int, p)) for p in re.findall(r'\((\d+),\s*(\d+)\)', m.group(1))} if m else set()


def installed(st):
    """Installed iOS runtimes on the Mac host, with the device type each row runs on."""
    d = json.loads(mac.sh(lab, st, 'xcrun simctl list -j'))
    out = []
    for r in d['runtimes']:
        if not r['identifier'].startswith('com.apple.CoreSimulator.SimRuntime.iOS') or not r.get('isAvailable'):
            continue
        # Some builds share a runtime identifier. Boot the explicit bundle below.
        if any(o['build'] == r['buildversion'] for o in out):
            continue
        types = r.get('supportedDeviceTypes', [])
        phones = [t for t in types if t.get('productFamily') == 'iPhone']
        pads = [t for t in types if t.get('productFamily') == 'iPad']
        rows = [(r['buildversion'], next((t for t in phones if t['name'] == PREFERRED_DEVICE), phones[0] if phones else None))]
        # an iPad row too where the runtime runs iPads (the device-specific iPhone runtimes do not)
        rows.append((r['buildversion'] + '-ipad', next((t for t in pads if t['name'] == PREFERRED_PAD), pads[0] if pads else None)))
        for key, t in rows:
            if t:
                out.append({'key': key, 'id': r['identifier'], 'version': r['version'], 'build': r['buildversion'],
                            'bundle': r['bundlePath'], 'device_type': t['identifier'], 'device_name': t['name']})
    return out


def candidates(have):
    """arm64 iOS runtimes in Apple's index that are newer than every installed one
    (a new release or beta): not the older versions Apple still serves."""
    raw = urllib.request.urlopen(INDEX, timeout=60).read()
    import plistlib
    idx = plistlib.loads(raw)
    builds = {r['build'] for r in have}
    newest = max((tuple(map(int, r['version'].split('.'))) for r in have), default=(0,))
    out = []
    for d in idx.get('downloadables', []):
        sv = d.get('simulatorVersion', {})
        b, v = sv.get('buildUpdate'), sv.get('version', '')
        if d.get('platform') != 'com.apple.platform.iphoneos' or not b or b in builds:
            continue
        if 'arm64' not in (d.get('architectures') or ['arm64']):
            continue
        try:
            mv = tuple(map(int, v.split('.')))
        except ValueError:
            continue
        if mv > newest:
            out.append({'version': v, 'build': b, 'name': d.get('name')})
    return out


def try_download(st, c):
    """xcodebuild -downloadPlatform for one candidate; True if it installed. A
    busy Mac's CoreSimulator service sometimes refuses the first connection."""
    for attempt in (1, 2):
        out = mac.sh(lab, st, f'xcodebuild -downloadPlatform iOS -buildVersion {shlex.quote(c["version"])} '
                              f'-architectureVariant arm64 2>&1 | grep -v "%" | tail -2', check=False).decode()
        if 'Unable to connect' not in out or attempt == 2:
            break
        time.sleep(60)
    lab.log(f'download iOS {c["version"]} ({c["build"]}): {out.strip().splitlines()[-1] if out.strip() else "?"}')
    return 'not available' not in out and 'error' not in out.lower()


def oracle(st, rt):
    """The real Simulator's half of one row, on the Mac host."""
    b = rt['build']
    script = f"""set -e
cd ~/lab/src
export SABLE_SIM_WORK={NIGHT}/work GH=~/lab/bin/gh
mkdir -p $SABLE_SIM_WORK/apps $SABLE_SIM_WORK/agent && cp -R ~/lab/built/apps/*.app $SABLE_SIM_WORK/apps/
U=$(xcrun simctl create nightly-{rt['key']} {rt['device_type']} {shlex.quote(rt['bundle'])})
trap 'xcrun simctl shutdown $U >/dev/null 2>&1; xcrun simctl delete $U' EXIT
xcrun simctl boot $U; xcrun simctl bootstatus $U -b >/dev/null 2>&1 || true
[ "$(xcrun simctl getenv $U SIMULATOR_RUNTIME_BUILD_VERSION)" = {b} ] || {{ echo "CoreSimulator did not boot {b}" >&2; exit 1; }}
rm -rf {NIGHT}/rows/{rt['key']}
scripts/version-matrix.sh --device $U --phase oracle {NIGHT}/rows/{rt['key']}
ls -d /Library/Developer/CoreSimulator/Caches/dyld/*/*.{b} 2>/dev/null | tail -1
"""
    out = mac.sh(lab, st, script).decode()
    lab.log(out.strip())
    cache = next((l for l in out.splitlines() if l.startswith('/Library/Developer/CoreSimulator/Caches/dyld/')), '')
    return cache


def mac_home(st):
    return mac.sh(lab, st, 'echo $HOME').decode().strip()


def ship_common(st, lst):
    """Device-type plists, agent and apps, as versions_remote.sh and matrix-sable.sh find them."""
    h = mac_home(st)
    mac.sh(lab, st, 'rm -rf ~/lab/built/devicetypes && mkdir -p ~/lab/built/devicetypes && '
                    'for d in /Library/Developer/CoreSimulator/Profiles/DeviceTypes ' + mac.DEV +
                    '/Platforms/iPhoneOS.platform/Library/Developer/CoreSimulator/Profiles/DeviceTypes; do '
                    '[ -d "$d" ] && for t in "$d"/iP*.simdevicetype; do n=$(basename "$t"); mkdir -p ~/lab/built/devicetypes/"$n"/Contents; '
                    'cp -R "$t"/Contents/Resources "$t"/Contents/Info.plist ~/lab/built/devicetypes/"$n"/Contents/ 2>/dev/null; done; done; true')
    lab.remote(lst, 'rm -rf /lab/apple/devicetypes /lab/apple/versions && mkdir -p /lab/apple/versions/ship')
    mac.to_linux(lab, st, BOX, f'{h}/lab/built/devicetypes', '/lab/apple')
    mac.to_linux(lab, st, BOX, f'{h}/lab/built/agent', '/lab/apple/versions/ship')
    mac.to_linux(lab, st, BOX, f'{h}/lab/built/apps', '/lab/apple/versions')


def ship_row(st, lst, rt, cache):
    """The runtime and its dyld cache unless the volume (cloned from the last
    snapshot) has them; True when something was copied."""
    b = rt['build']
    added = False
    have = lab.remote(lst, f'test -f /lab/apple/rt-{b}/Resources/RuntimeRoot/usr/lib/dyld_sim && echo yes', check=False).decode()
    if 'yes' not in have:
        mac.to_linux(lab, st, BOX, rt['bundle'] + '/Contents/Resources', f'/lab/apple/rt-{b}', sudo=True)
        added = True
    if cache:
        have = lab.remote(lst, f'ls /lab/apple/dyld-{b}/*/dyld_sim_shared_cache_arm64 2>/dev/null', check=False).decode()
        if not have.strip():
            lab.remote(lst, f'rm -rf /lab/apple/dyld-{b}')
            mac.to_linux(lab, st, BOX, cache, f'/lab/apple/dyld-{b}', sudo=True)
            added = True
    k = rt['key']
    lab.remote(lst, f'rm -rf /lab/nightly/rows/{k} && mkdir -p /lab/nightly/rows')
    mac.to_linux(lab, st, BOX, f'{mac_home(st)}/lab/nightly/rows/{k}', '/lab/nightly/rows')
    return added


def sable_row(lst, rt, cache):
    b = rt['build']
    dt = shlex.quote(f'/lab/apple/devicetypes/{rt["device_name"]}.simdevicetype')
    cmd = (f'cd /lab/src && sh scripts/matrix-sable.sh --sable /lab/target/release/sable '
           f'--root /lab/apple/rt-{b}/Resources/RuntimeRoot --device-type {dt} '
           f'--agent /lab/apple/versions/ship/agent/libSableAgent.dylib --apps /lab/apple/versions/apps '
           + (f'--dyld-cache "$(ls -d /lab/apple/dyld-{b}/* | head -1)" ' if cache else '') +
           f'/lab/nightly/rows/{rt["key"]} | tail -20')
    lab.log(lab.remote(lst, cmd, check=False).decode())


def fetch_row(lst, b, dest):
    """One row's text files (summary, logs, row.env), never frames, FIFOs or Apple
    files. Checked: a cut-off stream is fetched again."""
    import shutil
    for attempt in range(3):
        data = lab.remote(lst, f'cd /lab/nightly && tar -czf - --exclude="*.png" --exclude="*.bgra" --exclude="frames" '
                               f'--exclude="bin" --exclude="cache" --exclude="home" --exclude="*.profile" --exclude="input" '
                               f'rows/{b}', check=False)
        shutil.rmtree(dest / 'rows' / b, ignore_errors=True)
        dest.mkdir(parents=True, exist_ok=True)
        try:
            with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as t:
                t.extractall(dest, members=[m for m in t.getmembers() if m.isfile() or m.isdir()], filter='data')
        except (tarfile.TarError, EOFError) as e:
            lab.log(f'fetch {b}: {e}')
        if (dest / 'rows' / b / 'summary.txt').is_file():
            return
    raise RuntimeError(f'fetch {b}: no summary after 3 attempts')


def ci_ingress(open_):
    """A CI runner's address changes every run: open SSH from it on the lab's own
    security groups (tag Owner=fin:lab) at the start, close it again at the end."""
    ip = lab.my_ip() + '/32'
    groups = lab.aws('ec2', 'describe-security-groups', '--filters', 'Name=tag:Owner,Values=' + lab.OWNER)['SecurityGroups']
    for g in groups:
        has = any(r['CidrIp'] == ip for p in g.get('IpPermissions', []) for r in p.get('IpRanges', []))
        if open_ and not has and g['GroupName'] in ('keld-lab-mac',):
            lab.aws('ec2', 'authorize-security-group-ingress', '--group-id', g['GroupId'], '--protocol', 'tcp', '--port', '22', '--cidr', ip)
        if not open_ and has:
            lab.aws('ec2', 'revoke-security-group-ingress', '--group-id', g['GroupId'], '--protocol', 'tcp', '--port', '22', '--cidr', ip)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--ref', default='main')
    ap.add_argument('--keep', action='store_true', help='leave the Graviton up')
    ap.add_argument('--issue', action='store_true', help='open a GitHub issue on regression')
    ap.add_argument('--no-new', action='store_true', help='do not look for new runtimes')
    ap.add_argument('--only', default='', help='these builds only (comma-separated)')
    ap.add_argument('--work', default=os.environ.get('MAKO_THREAD_SCRATCH_DIR', '/tmp'))
    ap.add_argument('--ci', action='store_true', help='open SSH from this machine on the lab groups for the run, close it after')
    o = ap.parse_args()
    date = datetime.date.today().isoformat()
    st = lab.load('mac')
    if not st.get('instance'):
        print('no lab Mac host (lab up mac)', file=sys.stderr)
        return 2
    if o.ci:
        ci_ingress(True)
    try:
        return night(o, st, date)
    except (RuntimeError, subprocess.CalledProcessError) as e:
        lab.log(f'nightly setup or collection failed: {e}')
        return 2
    finally:
        if o.ci:
            ci_ingress(False)


def night(o, st, date):
    lab.sync('mac', type('O', (), {'ref': o.ref, 'apple': False})())
    mac.provision(lab, st)
    mac.build_apps(lab, st)
    have = installed(st)
    new_builds = []
    if not o.no_new:
        tested = tested_versions()
        for c in candidates(have):
            if try_download(st, c):
                new_builds.append(c['build'])
        have = installed(st)
        # an installed runtime outside loader::TESTED is new too: qualify it
        new_builds += sorted({r['build'] for r in have
                              if tuple(map(int, r['version'].split('.')[:2])) not in tested and r['build'] not in new_builds})
    if o.only:
        keep = set(o.only.split(','))
        have = [r for r in have if r['build'] in keep]
    if not have:
        lab.log('no installed runtime matches the requested builds')
        return 2
    lab.log('rows tonight: ' + ', '.join(f"iOS {r['version']} ({r['build']}, {r['device_name']})" for r in have))
    t0 = time.monotonic()
    lab.up_linux(BOX, Opts())
    try:
        lab.sync(BOX, Opts(ref=o.ref))
        lst = lab.load(BOX)
        lab.log(f'box up and built in {time.monotonic() - t0:.0f} s')
        added = False
        ship_common(st, lst)
        Path(o.work).mkdir(parents=True, exist_ok=True)
        work = Path(tempfile.mkdtemp(dir=o.work, prefix=f'nightly-{date}-'))
        for rt in have:
            cache = oracle(st, rt)
            added |= ship_row(st, lst, rt, cache)
            sable_row(lst, rt, cache)
            fetch_row(lst, rt['key'], work)
        e2e = lab.remote(lst, 'sh /lab/src/scripts/lab/versions_remote.sh /lab/nightly/e2e 2>&1 | tail -30', check=False).decode()
        lab.log(e2e)
        rows = work / 'rows'
        (work / 'e2e.txt').write_bytes(lab.remote(lst, 'cat /lab/nightly/e2e/summary.txt', check=False))
        sha = lab.remote(lst, 'cat /lab/src/.lab-sha', check=False).decode().strip()
        if added:
            lab.log(f'new runtimes or caches tonight: snapshot {keep_runtimes(lst)} for the next night')
        lab.log(f'night done in {time.monotonic() - t0:.0f} s')
    finally:
        if not o.keep:
            lab.down_linux(BOX)
    r = subprocess.run([sys.executable, str(ROOT / 'scripts/matrix-report.py'), str(rows), '--out', str(EVIDENCE),
                        '--previous', str(EVIDENCE / 'latest.json'), '--e2e', str(work / 'e2e.txt'),
                        '--new', ','.join(new_builds), '--date', date, '--commit', sha[:12]])
    if r.returncode == 1 and o.issue:
        md = EVIDENCE / f'{date}.md'
        subprocess.run(['gh', 'issue', 'create', '--title', f'Runtime versions: regression on {date}',
                        '--body-file', str(md)], check=False)
    return r.returncode


if __name__ == '__main__':
    sys.exit(main())
