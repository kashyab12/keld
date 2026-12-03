"""The EC2 Mac host: Xcode, the iOS Simulator runtime, app builds, Simulator references,
the quiet Simulator baseline and Sable inside a Linux arm64 VM (Lima, Virtualization.framework)
on the same hardware.

  lab apps             build the agent and apps there, take Simulator screenshots, copy them
                       (with the runtime) straight to the Linux boxes inside the region
  lab bar mac          the Simulator side and the Sable-in-VM side, one report
"""
import json
import os
from pathlib import Path
import shlex
import subprocess
import time

HERE = Path(__file__).resolve().parent
DEV = '/Applications/Xcode.app/Contents/Developer'
BREW = 'eval "$(/opt/homebrew/bin/brew shellenv)"; '
X = f'export DEVELOPER_DIR={DEV}; '
DEVICE = 'iPhone 18 Pro'


def sh(lab, st, cmd, check=True, stream=False, input=None):
    return lab.remote(st, BREW + X + cmd, check=check, stream=stream, input=input)


def provision(lab, st):
    """Xcode (copied from the controlling Mac by `lab up mac`) and the iOS platform."""
    out = sh(lab, st, 'xcodebuild -version 2>&1 | head -2; xcrun simctl runtime list 2>&1 | grep -c Ready', check=False).decode()
    if 'Xcode' not in out:
        sh(lab, st, f'sudo xcode-select -s {DEV} && sudo xcodebuild -license accept && sudo xcodebuild -runFirstLaunch', stream=True)
    if out.strip().endswith('\n0') or 'Ready' not in sh(lab, st, 'xcrun simctl runtime list', check=False).decode():
        t = time.monotonic()
        sh(lab, st, 'xcodebuild -downloadPlatform iOS 2>&1 | tail -3', stream=True)
        lab.log(f'iOS platform downloaded in {time.monotonic() - t:.0f} s')
    return sh(lab, st, 'xcodebuild -version; xcrun simctl runtime list').decode()


def runtime_root(lab, st, build=None):
    d = json.loads(sh(lab, st, 'xcrun simctl list -j runtimes'))
    rts = [r for r in d['runtimes'] if r['identifier'].startswith('com.apple.CoreSimulator.SimRuntime.iOS') and r.get('isAvailable')]
    if build:
        rts = [r for r in rts if r['buildversion'] == build] or rts
    r = rts[0]
    return r['bundlePath'] + '/Contents/Resources/RuntimeRoot', r['buildversion'], r['version'], r['identifier']


GH_SHIM = """#!/bin/sh
# stands in for `gh api repos/Verbiflow/iphone-sandbox/contents/demo-app/F --jq .content`
f=$(echo "$2" | sed 's|.*/demo-app/||'); base64 < "$HOME/lab/sandbox/$f"
"""


def build_apps(lab, st):
    """Agent + UIKitTemplate + SandboxDemo (scripts/build-sim-*.sh) into ~/lab/built on the Mac host."""
    sb = HERE.parent.parent / '.lab-sandbox'
    tmp = Path(os.environ.get('MAKO_THREAD_SCRATCH_DIR', '/tmp')) / 'lab-sandbox'
    tmp.mkdir(parents=True, exist_ok=True)
    for f in ('App.swift', 'build.sh'):
        data = subprocess.run(['gh', 'api', f'repos/Verbiflow/iphone-sandbox/contents/demo-app/{f}', '--jq', '.content'], capture_output=True, check=True).stdout
        sh(lab, st, f'mkdir -p ~/lab/sandbox && base64 -d > ~/lab/sandbox/{f}', input=data)
    sh(lab, st, 'mkdir -p ~/lab/bin && cat > ~/lab/bin/gh && chmod +x ~/lab/bin/gh', input=GH_SHIM.encode())
    sh(lab, st, 'cd ~/lab/src && rm -rf ~/lab/built && mkdir -p ~/lab/built/agent ~/lab/built/apps '
                '&& scripts/build-sim-agent.sh ~/lab/built/agent && GH=~/lab/bin/gh scripts/build-sim-apps.sh ~/lab/built/apps '
                '&& scripts/make-firstframe-app.sh ~/lab/built/firstframe >/dev/null; ls ~/lab/built/apps ~/lab/built/agent', stream=True)


def references(lab, st, apps=('UIKitTemplate', 'SandboxDemo')):
    """Real Simulator screenshots of each app on DEVICE, settled, into ~/lab/built/ref."""
    script = f"""set -e
mkdir -p ~/lab/built/ref
U=$(xcrun simctl create lab-ref "{DEVICE}")
trap 'xcrun simctl shutdown $U >/dev/null 2>&1; xcrun simctl delete $U' EXIT
xcrun simctl boot $U; xcrun simctl bootstatus $U >/dev/null
for a in {' '.join(apps)}; do
  xcrun simctl install $U ~/lab/built/apps/$a.app
  id=$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' ~/lab/built/apps/$a.app/Info.plist)
  xcrun simctl launch $U $id >/dev/null; sleep 8
  xcrun simctl io $U screenshot --type=png ~/lab/built/ref/$a.png >/dev/null 2>&1
  xcrun simctl terminate $U $id || true
  sips -g pixelWidth -g pixelHeight ~/lab/built/ref/$a.png | tail -2
done
"""
    sh(lab, st, script, stream=True)


def to_linux(lab, st, target, src, dest, sudo=False):
    """Copy SRC on the Mac host straight to DEST on a Linux lab box over the VPC (private addresses):
    tar | zstd | ssh. Never through this laptop, never to storage."""
    lst = lab.load(target)
    inst = lab.aws('ec2', 'describe-instances', '--instance-ids', lst['instance'])['Reservations'][0]['Instances'][0]
    mac = lab.aws('ec2', 'describe-instances', '--instance-ids', st['instance'], region=st['region'])['Reservations'][0]['Instances'][0]
    group = inst['SecurityGroups'][0]['GroupId']
    cidr = mac['PrivateIpAddress'] + '/32'
    perms = lab.aws('ec2', 'describe-security-groups', '--group-ids', group)['SecurityGroups'][0]['IpPermissions']
    if not any(r['CidrIp'] == cidr for p in perms for r in p.get('IpRanges', [])):
        lab.aws('ec2', 'authorize-security-group-ingress', '--group-id', group, '--protocol', 'tcp', '--port', '22', '--cidr', cidr)
    sh(lab, st, 'mkdir -p ~/.lab-keys && chmod 700 ~/.lab-keys && cat > ~/.lab-keys/linux && chmod 600 ~/.lab-keys/linux', input=Path(lst['key']).read_bytes())
    p = Path(src)
    # Post-quantum SSH (scripts/pq_ssh.py) with Homebrew's OpenSSH 10.6: Apple's 10.5 has no
    # ssh-mldsa44-ed25519. The box's host key is the one this machine already holds for it,
    # pinned under the private address, so the Mac host never trusts a key on first use.
    pq = lab.pq_ssh
    sh(lab, st, f'[ -x {pq.MAC_HOST_SSH} ] || HOMEBREW_NO_AUTO_UPDATE=1 brew install -q openssh >/dev/null')
    found = subprocess.run([str(Path(pq.keygen())), '-F', lst['address'], '-f', lst.get('known_hosts', str(lab.HOME / 'known_hosts'))], capture_output=True, text=True).stdout
    hostkey = next((l.split()[-2:] for l in found.splitlines() if l.split()[-2:-1] == [pq.KEY]), None)
    if not hostkey:
        raise SystemExit(f'no {pq.KEY} host key for {target} in its known_hosts: connect to it from here first')
    ip = inst['PrivateIpAddress']
    kh = f'~/.lab-keys/known_hosts-{target}'
    sh(lab, st, f'echo {shlex.quote(" ".join([ip, *hostkey]))} > {kh}')
    ssh = f'{pq.mac_host_command()} -i ~/.lab-keys/linux -o StrictHostKeyChecking=yes -o UserKnownHostsFile={kh} -o ServerAliveInterval=30 ubuntu@{ip}'
    t = time.monotonic()
    sh(lab, st, f'{"sudo " if sudo else ""}tar -cf - -C {shlex.quote(str(p.parent))} {shlex.quote(p.name)} 2>/tmp/lab-tar.err | zstd -q -T0 -3 -c | '
                f'{ssh} "mkdir -p {dest} && zstd -dc | tar -xf - -C {dest} --no-same-owner"; grep -v "Permission denied" /tmp/lab-tar.err | tail -3', stream=True)
    lab.log(f'{p.name} -> {target}:{dest} in {time.monotonic() - t:.0f} s')


def main(o, lab):
    """`lab apps`: build on the Mac host, take references, copy runtime + builds to every Linux box
    that is up (or only --target; --no-build reuses what the Mac host built last). Device types go
    as plists only, and the Mac's host libraries never: Sable has its own."""
    st = lab.load('mac')
    if not getattr(o, 'no_build', False):
        lab.sync('mac', type('O', (), {'ref': getattr(o, 'ref', 'main'), 'apple': False})())
        print(provision(lab, st))
        build_apps(lab, st)
        references(lab, st)
    for target in ([o.target] if getattr(o, 'target', None) else lab.LINUX):
        lst = lab.load(target)
        if not lst.get('address') or not lab.owned(['Name=tag:KeldLab,Values=' + target]):
            continue
        root, build, version, _ = runtime_root(lab, st, '24B8117')
        have = lab.remote(lst, 'cat /lab/apple/runtime/BUILD 2>/dev/null', check=False).decode().strip()
        if have != build:
            lab.remote(lst, 'rm -rf /lab/apple/runtime && mkdir -p /lab/apple/runtime')
            to_linux(lab, st, target, root, '/lab/apple/runtime', sudo=True)
            lab.remote(lst, f'echo {build} > /lab/apple/runtime/BUILD; echo {version} > /lab/apple/runtime/VERSION')
        # plists only: a device type's executable is a macOS CoreSimulator plug-in
        sh(lab, st, 'rm -rf ~/lab/built/devicetypes ~/lab/built/hostlib && mkdir -p ~/lab/built/devicetypes && '
                    'for d in /Library/Developer/CoreSimulator/Profiles/DeviceTypes ' + DEV + '/Platforms/iPhoneOS.platform/Library/Developer/CoreSimulator/Profiles/DeviceTypes; do '
                    '[ -d "$d" ] && for t in "$d"/iP*.simdevicetype; do n=$(basename "$t"); mkdir -p ~/lab/built/devicetypes/"$n"/Contents; '
                    'cp -R "$t"/Contents/Resources "$t"/Contents/Info.plist ~/lab/built/devicetypes/"$n"/Contents/ 2>/dev/null; done; done; '
                    'ls ~/lab/built/devicetypes | wc -l')
        for sub in ('agent', 'apps', 'ref', 'devicetypes'):
            lab.remote(lst, f'rm -rf /lab/apple/{sub}')
            to_linux(lab, st, target, f'/Users/ec2-user/lab/built/{sub}', '/lab/apple')


# ---------------------------------------------------------------- lab bar mac

def vm(lab, st, cmd, check=True, stream=False, input=None):
    return sh(lab, st, 'limactl shell --workdir / sable -- bash -c ' + shlex.quote(lab.ENV + cmd), check=check, stream=stream, input=input)


def vm_prepare(lab, st, o):
    """Runtime, device types, agent and apps into the VM's own disk (/lab/apple), the
    source into /lab/src, and a release build: the VM then looks like a Linux lab box."""
    root, build, version, _ = runtime_root(lab, st, '24B8117')
    have = vm(lab, st, 'cat /lab/apple/runtime/BUILD 2>/dev/null', check=False).decode().strip()
    if have != build:
        sh(lab, st, f'sudo tar -cf - -C {shlex.quote(str(Path(root).parent))} RuntimeRoot 2>/dev/null | '
                    'limactl shell sable -- bash -c "mkdir -p /lab/apple/runtime && tar -xf - -C /lab/apple/runtime"', stream=True)
        vm(lab, st, f'echo {build} > /lab/apple/runtime/BUILD; echo {version} > /lab/apple/runtime/VERSION')
    dt = f'{DEV}/Platforms/iPhoneOS.platform/Library/Developer/CoreSimulator/Profiles/DeviceTypes'
    sh(lab, st, f'D="{dt}"; [ -d "$D" ] || D=/Library/Developer/CoreSimulator/Profiles/DeviceTypes; '
                '(cd "$D/.." && tar -cf - DeviceTypes) | limactl shell sable -- bash -c "rm -rf /lab/apple/devicetypes; mkdir -p /lab/apple && tar -xf - -C /lab/apple && mv /lab/apple/DeviceTypes /lab/apple/devicetypes"; '
                'tar -cf - -C ~/lab/built agent apps ref | limactl shell sable -- bash -c "rm -rf /lab/apple/agent /lab/apple/apps /lab/apple/ref; tar -xf - -C /lab/apple"', stream=True)
    sha, tar, _ = lab.source_tar(o.ref if hasattr(o, 'ref') else 'HEAD')
    vm(lab, st, 'rm -rf /lab/src && mkdir -p /lab/src /lab/out /lab/bin && tar -xz -C /lab/src', input=tar)
    vm(lab, st, '[ -x /lab/cargo/bin/cargo ] || curl --proto =https --tlsv1.2 -fsS https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain 1.93.1 >/dev/null; '
                'cd /lab/src && cargo build --release --locked -p sable 2>&1 | tail -2', stream=True)
    return sha


def quiet(lab, st, below=1.5, minutes=15):
    """Wait until the Mac's 1-minute load average is below `below` (builds, the VM, Spotlight)."""
    sh(lab, st, f'for i in $(seq {minutes * 6}); do l=$(sysctl -n vm.loadavg | awk "{{print \\$2}}"); '
                f'awk "BEGIN{{exit !($l < {below})}}" && break; sleep 10; done; sysctl -n vm.loadavg', check=False)


def sim_baseline(lab, st, ns, timeout_s=1800):
    """scripts/baselines/sim_baseline.py (FirstFrame on N Simulators, simbench) on the quiet host."""
    if not ns:
        return ''
    env = 'export MAKO_THREAD_DATA_DIR=$HOME/lab/out SIM_BUILD_DIR=$HOME/lab/out/baselines; '
    # simbench: AXe's prebuilt FBSimulatorControl needs a matching Swift; if it doesn't build here, copy a built one to
    # ~/lab/out/baselines/bin (and add the Frameworks rpath). A failure is reported, not fatal.
    rc = sh(lab, st, env + 'cd ~/lab/src && mkdir -p $SIM_BUILD_DIR/build && scripts/make-firstframe-app.sh $SIM_BUILD_DIR/build >/dev/null '
                     '&& { [ -x $SIM_BUILD_DIR/bin/simbench ] || scripts/baselines/simbench/build.sh >/dev/null; }', check=False, stream=True)
    if rc:
        return 'sim_baseline.py not run: simbench did not build (see scripts/baselines/simbench/build.sh)'
    # One sim_baseline.py run per N, each under a hard alarm (perl: macOS has no timeout(1)), so a hang
    # can't hold the host. Progress goes to ~/lab/out/sim-sweep.log on the Mac as it happens; the sweep
    # stops at the first N that times out, fails or no longer holds the target. Each N's Simulators are
    # deleted by sim_baseline.py itself; after a timeout, by the ledger.
    log = '$HOME/lab/out/sim-sweep.log'
    out = []
    for n in [int(v) for v in ns.split(',') if v]:
        quiet(lab, st)
        rc = sh(lab, st, env + f'cd ~/lab/src && echo "== N={n} start $(date -u +%FT%TZ)" >> {log}; '
                f'perl -e \'alarm shift; exec @ARGV\' {timeout_s} python3 scripts/baselines/sim_baseline.py {n} '
                f'--settle 60 --load-limit 3 --max-n {n} >> {log} 2>&1; rc=$?; echo "== N={n} exit $rc $(date -u +%FT%TZ)" >> {log}; exit $rc',
                check=False, stream=True)
        if rc:
            sh(lab, st, 'for u in $(grep -ohE "[0-9A-F-]{36}" ~/lab/out/baselines/created-simulators.txt 2>/dev/null | sort -u); do '
                        'xcrun simctl shutdown $u >/dev/null 2>&1; xcrun simctl delete $u >/dev/null 2>&1; done', check=False)
            out.append(f'N={n}: stopped (exit {rc}{", timed out after " + str(timeout_s) + " s" if rc in (142, 14) else ""})')
            break
        last = sh(lab, st, 'f=$(ls -td ~/lab/out/baselines/sim/*/ | head -1)n' + str(n) + '.json; '
                           'python3 -c "import json,sys;print(json.load(open(sys.argv[1]))[\'holds_target\'])" $f', check=False).decode().strip()
        out.append(f'N={n}: holds target {last}')
        if last != 'True':
            break
    table = sh(lab, st, env + 'cd ~/lab/src && python3 scripts/baselines/sim_table.py 2>&1 | tail -30', check=False).decode()
    return '\n'.join(out) + '\n' + table


def sim_bar(lab, st):
    """The real Simulator on this Mac, same apps and device: boot (cold start), app launch to a settled
    screenshot, memory per booted phone; then the FirstFrame sweep (scripts/baselines/sim_baseline.py)."""
    script = f"""set -e
out=~/lab/out/sim; mkdir -p $out
U=$(xcrun simctl create lab-bar "{DEVICE}")
trap 'xcrun simctl shutdown $U >/dev/null 2>&1; xcrun simctl delete $U' EXIT
t0=$(python3 -c 'import time;print(time.time())')
xcrun simctl boot $U; xcrun simctl bootstatus $U >/dev/null
t1=$(python3 -c 'import time;print(time.time())')
for a in SandboxDemo UIKitTemplate; do
  xcrun simctl install $U ~/lab/built/apps/$a.app
  id=$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' ~/lab/built/apps/$a.app/Info.plist)
  for i in 1 2 3; do
    s=$(python3 -c 'import time;print(time.time())'); xcrun simctl launch $U $id >/dev/null; e=$(python3 -c 'import time;print(time.time())')
    echo "launch $a $i $(python3 -c "print(round($e-$s,3))")"; sleep 3; xcrun simctl terminate $U $id
  done
done
echo "boot_s $(python3 -c "print(round($t1-$t0,2))")"
sleep 20
pids=$(pgrep -f "launchd_sim.*$U" | head -1)
echo "phone_footprint_mb $(sudo footprint -p $pids 2>/dev/null | awk '/TOTAL/{{print $(NF-1), $NF}}' | head -1)"
echo "phone_processes $(pgrep -P $pids | wc -l | tr -d ' ')"
"""
    return sh(lab, st, script, check=False).decode()


def bar_mac(lab, o, st):
    import bar_suite
    provision(lab, st)
    sh(lab, st, 'limactl start sable >/dev/null 2>&1; limactl list | tail -1')
    sha = vm_prepare(lab, st, o)
    lab.log('Sable in the VM first; the Simulator after, on a quiet host')
    bar_suite.push_runner(lab, {**st, 'user': 'ec2-user'}, where='~/lab/bin')
    vm(lab, st, 'cat > /lab/bin/bar_remote.py', input=(HERE / 'bar_remote.py').read_bytes())
    args = f'--n {shlex.quote(o.n)}' + (' --cold-runs 1 --warm-runs 2 --taps 20 --fps-seconds 5' if o.quick else '')
    quiet(lab, st)
    vm(lab, st, f'{lab.phone_cpu_env()}python3 /lab/bin/bar_remote.py {args} > /lab/out/bar.json 2> /lab/out/bar.log', check=False)
    out = vm(lab, st, 'cat /lab/out/bar.json', check=False).decode()
    sh(lab, st, 'limactl stop sable >/dev/null 2>&1', check=False)  # the Simulator gets the whole Mac
    quiet(lab, st)
    sim = sim_bar(lab, st)
    base = sim_baseline(lab, st, o.sim_sweep)
    sh(lab, st, 'limactl start sable >/dev/null 2>&1', check=False)
    try:
        res = json.loads(out)
    except json.JSONDecodeError:
        res = {'error': 'bar_remote failed in the VM', 'log_tail': vm(lab, st, 'tail -c 3000 /lab/out/bar.log', check=False).decode()}
    hw = sh(lab, st, 'sysctl -n machdep.cpu.brand_string hw.memsize hw.ncpu; sysctl -n vm.loadavg; sw_vers -productVersion; xcodebuild -version | head -1').decode().split('\n')
    md = ['## The real Simulator on the same Mac', '', 'The VM was stopped and the host left to go quiet first. `launch` is `simctl launch` returning (the app process is running), '
          'not a first-frame time; `boot_s` is `simctl boot` + `bootstatus` of a fresh phone (the Simulator\'s cold start).', '', f'Host: {hw[0]}, {int(hw[1]) // 2**30} GB, {hw[2]} cores, macOS {hw[4]}, {hw[5]}; load {hw[3]}. '
          f'Sable above ran in a Lima VM (vz, 8 vCPUs, 16 GiB) on this host.', '', '```', sim.strip(), '```', '', '### scripts/baselines/sim_baseline.py (FirstFrame, N Simulators)', '', '```', base.strip()[-6000:], '```', '']
    st = {**st, 'synced': {'sha': sha}}
    return bar_suite.report(lab, 'mac', st, res, extra={'simulator': sim, 'sim_baseline': base, 'markdown': md})


SWEEP = r"""#!/bin/zsh
# The Simulator sweep, run detached on the Mac host (a disowned job, HUP ignored), so nothing on the controlling side can stop
# it half way. Each N: wait for a quiet host, then scripts/baselines/sim_baseline.py N under a hard alarm.
# Stops at the first N that times out, fails or stops holding the target. The VM is stopped for it and
# started again at the end. Progress: ~/lab/out/sim-sweep.log; state: ~/lab/out/sim-sweep.state.
trap "" HUP
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer MAKO_THREAD_DATA_DIR=$HOME/lab/out SIM_BUILD_DIR=$HOME/lab/out/baselines
eval "$(/opt/homebrew/bin/brew shellenv)"
L=$HOME/lab/out/sim-sweep.log; S=$HOME/lab/out/sim-sweep.state
echo running > $S
limactl stop sable >/dev/null 2>&1
cd $HOME/lab/src
for n in ${=NS}; do
  for i in $(seq 90); do l=$(sysctl -n vm.loadavg | awk '{print $2}'); awk "BEGIN{exit !($l < 3)}" && break; sleep 10; done
  echo "== N=$n start $(date -u +%FT%TZ) load $(sysctl -n vm.loadavg)" >> $L
  perl -e 'alarm shift; exec @ARGV' $TIMEOUT python3 scripts/baselines/sim_baseline.py $n --settle 60 --load-limit 3 --max-n $n >> $L 2>&1
  rc=$?
  echo "== N=$n exit $rc $(date -u +%FT%TZ)" >> $L
  if [ $rc -ne 0 ]; then
    for u in $(grep -ohE "[0-9A-F-]{36}" $HOME/lab/out/baselines/created-simulators.txt 2>/dev/null | sort -u); do
      xcrun simctl shutdown $u >/dev/null 2>&1; xcrun simctl delete $u >/dev/null 2>&1; done
    echo "== stopped at N=$n (exit $rc$( [ $rc -eq 142 ] && echo ', timed out' ))" >> $L; break
  fi
  f=$(ls -td $HOME/lab/out/baselines/sim/*/ | head -1)n$n.json
  h=$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['holds_target'])" $f 2>/dev/null)
  echo "== N=$n holds_target $h" >> $L
  [ "$h" = True ] || break
done
limactl start sable >/dev/null 2>&1
echo "done $(date -u +%FT%TZ)" > $S
"""


def sim_sweep(o, lab):
    """`lab simsweep`: start the detached Simulator sweep on the Mac host (or --status: its progress)."""
    st = lab.load('mac')
    if o.status:
        print(sh(lab, st, 'cat ~/lab/out/sim-sweep.state; grep "^==\\|^N=" ~/lab/out/sim-sweep.log | tail -30', check=False).decode())
        return
    sh(lab, st, 'mkdir -p ~/lab/out && cat > ~/lab/bin-sim-sweep.zsh && chmod +x ~/lab/bin-sim-sweep.zsh', input=SWEEP.encode())
    sh(lab, st, f'grep -q running ~/lab/out/sim-sweep.state 2>/dev/null && pgrep -f bin-sim-sweep >/dev/null && {{ echo already running; exit 0; }}; '
                f': > ~/lab/out/sim-sweep.log; NS="{o.ns.replace(",", " ")}" TIMEOUT={o.timeout} ~/lab/bin-sim-sweep.zsh </dev/null >>~/lab/out/sim-sweep.log 2>&1 &! '
                'sleep 2; cat ~/lab/out/sim-sweep.state', stream=True)
