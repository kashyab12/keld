#!/usr/bin/env python3
"""Short-lived c7i (x86-64) box for profiling xjit on real hardware.

  python3 scripts/fleet/xjit-devbox.py up [--minutes 120]   # prints the state path
  python3 scripts/fleet/xjit-devbox.py sync STATE           # ship working tree (allowlisted) + ELFs, build
  python3 scripts/fleet/xjit-devbox.py sh STATE 'command'   # run in ~/sable
  python3 scripts/fleet/xjit-devbox.py down STATE           # terminate, zero-leftover query

Launch, tagging (KeldPurpose=xjit-bench), caller-IP-only SSH, IMDSv2,
instance-initiated shutdown = terminate and the in-guest shutdown timer all
come from scripts/fleet/xjit-bench.py. Only the same allowlisted paths are
shipped (no Apple files). Timings from this box are for development; the
reported benchmark is xjit-bench.py.
"""
import importlib.util
import io
import json
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('xb', HERE / 'xjit-bench.py')
xb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(xb)


def state(path):
    return json.loads(Path(path).read_text())


def up(minutes):
    import os
    private_root = Path(os.environ.get('MAKO_THREAD_DATA_DIR', str(Path.home() / '.cache/keld-sable'))) / 'xjit-bench'
    private_root.mkdir(parents=True, exist_ok=True)
    ip = urllib.request.urlopen('https://checkip.amazonaws.com', timeout=15).read().decode().strip()
    states = {}
    xb.launch('x86', 'devbox', minutes, ip, states, private_root)
    st = state(states['x86'])
    subprocess.run(xb.ssh_base(st) + ['sudo apt-get install -y -qq linux-tools-common linux-tools-aws "linux-tools-$(uname -r)" >/dev/null 2>&1; '
                                      'sudo sysctl -w kernel.perf_event_paranoid=-1 >/dev/null; echo perf: $(which perf)'], check=False)
    print(states['x86'])


def sync(path):
    st = state(path)
    files = subprocess.run(['git', 'ls-files', *xb.ALLOWLIST], cwd=xb.ROOT, capture_output=True, text=True, check=True).stdout.split()
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode='w:gz') as tar:
        for f in files:
            data = (xb.ROOT / f).read_bytes()
            if data[:4] in xb.MACHO_MAGICS and f not in xb.MACHO_FIXTURES.values():
                sys.exit('refusing Mach-O ' + f)
            tar.add(xb.ROOT / f, arcname=f)
        for elf in sorted((xb.ROOT / 'artifacts/xjit-bench').glob('*.elf')):
            xb.check_static_aarch64(elf.read_bytes(), elf.name)
            tar.add(elf, arcname='xbench-elf/' + elf.name)
    subprocess.run(xb.ssh_base(st) + ['rm -rf sable && mkdir -p sable && tar xzf - -C sable'], input=buf.getvalue(), check=True)
    sh(path, '. ~/.cargo/env && cargo build --release 2>&1 | tail -2')


def sh(path, cmd):
    st = state(path)
    return subprocess.run(xb.ssh_base(st) + ['cd sable && ' + cmd]).returncode


def down(path):
    receipt = xb.smoke().cleanup(Path(path))
    left = xb.zero_leftover({'x86': path})
    print(json.dumps({'cleanup': receipt, 'zero': left['zero'], 'active': left['any_active_xjit_bench_instances']}, default=str))


if __name__ == '__main__':
    cmd = sys.argv[1]
    if cmd == 'up':
        up(int(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[2] == '--minutes' else 120)
    elif cmd == 'sync':
        sync(sys.argv[2])
    elif cmd == 'sh':
        sys.exit(sh(sys.argv[2], sys.argv[3]))
    elif cmd == 'down':
        down(sys.argv[2])
