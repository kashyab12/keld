#!/usr/bin/env python3
"""Kernel conformance: the iOS runtime's own command-line tools under Sable
against the real Simulator.

  # on a Mac with Xcode and a booted iOS Simulator device (ROOT: its runtime root):
  python3 scripts/kernel-conformance.py oracle --device UDID --root ROOT --out sim.json
  # on Linux with the same runtime:
  python3 scripts/kernel-conformance.py sable --sable target/release/sable \\
      --root RUNTIME_ROOT --out sable.json
  python3 scripts/kernel-conformance.py diff sim.json sable.json [--report report.md]

`simctl spawn /usr/bin/X` runs the Mac's own X when macOS has one, so the
oracle runs the runtime's binaries through a symlink tree instead.

Every case runs a tool from the runtime root (/usr/bin, /bin) with fixed
inputs in a fresh work directory, and records its exit status, stdout and
stderr. Outputs are normalized (the work directory, pids, addresses, times)
before they are compared; a case passes when status and both streams match.
Tools that need other processes (vmmap, sample, heap) or daemons Sable does
not run are left out; see CASES for what is in.

The Simulator's results are data, not Apple files: they may be committed
(modules/sable/fixtures/conformance/sim.json).
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

# Input files every case's work directory holds.
FILES = {
    'in.xml': '<?xml version="1.0"?>\n<root><item id="1">one</item><item id="2">two &amp; three</item>'
              '<empty/></root>\n',
    'bad.xml': '<root><unclosed></root>\n',
    'dtd.xml': '<?xml version="1.0"?>\n<!DOCTYPE note [<!ELEMENT note (to)><!ELEMENT to (#PCDATA)>]>\n'
               '<note><to>you</to></note>\n',
    'tabs.txt': 'a\tb\tc\n\tindented\n  spaces\t\tmixed\n',
    'page.html': '<html><head><title>t</title></head><body><p>unclosed<b>bold</body></html>\n',
    'plist.plist': '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
                   '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n<plist version="1.0"><dict>'
                   '<key>name</key><string>sable</string><key>count</key><integer>3</integer>'
                   '<key>list</key><array><true/><real>1.5</real></array></dict></plist>\n',
    'big.txt': ''.join(f'line {i:05d} ' + 'x' * (i % 40) + '\n' for i in range(4000)),
}

# (name, argv). {W} is the work directory.
CASES = [
    ('xmllint-version', ['/usr/bin/xmllint', '--version']),
    ('xmllint-format', ['/usr/bin/xmllint', '--format', '{W}/in.xml']),
    ('xmllint-xpath', ['/usr/bin/xmllint', '--xpath', '//item[@id="2"]/text()', '{W}/in.xml']),
    ('xmllint-bad', ['/usr/bin/xmllint', '--noout', '{W}/bad.xml']),
    ('xmllint-valid', ['/usr/bin/xmllint', '--noout', '--valid', '{W}/dtd.xml']),
    ('xmllint-stream', ['/usr/bin/xmllint', '--stream', '--noout', '{W}/big.txt']),
    ('xmllint-c14n', ['/usr/bin/xmllint', '--c14n', '{W}/in.xml']),
    ('xmllint-missing', ['/usr/bin/xmllint', '--noout', '{W}/nope.xml']),
    ('xmllint-out', ['/usr/bin/xmllint', '--format', '--output', '{W}/out.xml', '{W}/in.xml']),
    ('xmlcatalog-help', ['/usr/bin/xmlcatalog']),
    ('tab2space', ['/usr/bin/tab2space', '-t4', '{W}/tabs.txt']),
    ('tab2space-tabs', ['/usr/bin/tab2space', '-tabs', '-t8', '{W}/tabs.txt']),
    ('truncate-grow', ['/usr/bin/truncate', '-s', '12345', '{W}/t1']),
    ('truncate-shrink', ['/usr/bin/truncate', '-s', '100', '{W}/big.txt']),
    ('truncate-missing-dir', ['/usr/bin/truncate', '-s', '1', '{W}/no/such/file']),
    ('tidy-version', ['/usr/bin/tidy', '-v']),
    ('tidy-html', ['/usr/bin/tidy', '-q', '--tidy-mark', 'no', '{W}/page.html']),
    ('swift-inspect-help', ['/usr/bin/swift-inspect', '--help']),
    ('log-help', ['/usr/bin/log', 'help']),
    ('symbols-help', ['/usr/bin/symbols', '-h']),
    ('atos-help', ['/usr/bin/atos', '-h']),
    ('defaults-help', ['/usr/bin/defaults', 'help']),
    ('notifyutil-help', ['/usr/bin/notifyutil']),
    ('df-header', ['/bin/df', '-k', '{W}']),
    ('stringdups-help', ['/usr/bin/stringdups', '-h']),
    ('defaults-write-file', ['/usr/bin/defaults', 'write', '{W}/prefs', 'answer', '-int', '42']),
    ('defaults-read-file', ['/usr/bin/defaults', 'read', '{W}/plist']),
    ('defaults-read-key', ['/usr/bin/defaults', 'read', '{W}/plist', 'name']),
    ('defaults-read-missing', ['/usr/bin/defaults', 'read', '{W}/plist', 'nope']),
    ('defaults-type', ['/usr/bin/defaults', 'read-type', '{W}/plist', 'count']),
    ('defaults-export', ['/usr/bin/defaults', 'export', '{W}/plist', '-']),
    ('notifyutil-get', ['/usr/bin/notifyutil', '-g', 'com.sable.kernel.test']),
    ('notifyutil-post', ['/usr/bin/notifyutil', '-p', 'com.sable.kernel.test']),
    ('truncate-ref', ['/usr/bin/truncate', '-r', '{W}/tabs.txt', '{W}/in.xml']),
    ('truncate-nocreate', ['/usr/bin/truncate', '-c', '-s', '10', '{W}/absent']),
    ('truncate-relative', ['/usr/bin/truncate', '-s', '+1k', '{W}/tabs.txt']),
    ('xmllint-memory', ['/usr/bin/xmllint', '--memory', '--format', '{W}/in.xml']),
    ('xmllint-noent', ['/usr/bin/xmllint', '--noent', '--dropdtd', '{W}/dtd.xml']),
    ('xmllint-html', ['/usr/bin/xmllint', '--html', '--format', '{W}/page.html']),
    ('xmllint-dir', ['/usr/bin/xmllint', '--noout', '{W}']),
    ('xmlcatalog-create', ['/usr/bin/xmlcatalog', '--create', '--noout', '{W}/catalog.xml']),
    ('tidy-xml', ['/usr/bin/tidy', '-xml', '-q', '{W}/in.xml']),
    ('tidy-write', ['/usr/bin/tidy', '-q', '-m', '--tidy-mark', 'no', '{W}/page.html']),
]

DEV = os.environ.get('DEVELOPER_DIR', '/Applications/Xcode.app/Contents/Developer')


def workdir():
    w = tempfile.mkdtemp(prefix='kc.')
    for name, text in FILES.items():
        with open(os.path.join(w, name), 'w') as f:
            f.write(text)
    return w


def snapshot(w):
    """Sizes of the work directory's files after a case (its side effects)."""
    out = {}
    for name in sorted(os.listdir(w)):
        p = os.path.join(w, name)
        if os.path.isfile(p):
            out[name] = os.path.getsize(p)
    return out


def load_timeout(base):
    """The per-case limit, longer on a loaded host: a case is a whole process
    launch, and on a busy Mac (Docker, Simulators) one can take far longer
    than its work."""
    try:
        load = os.getloadavg()[0] / (os.cpu_count() or 1)
    except OSError:
        load = 0
    return base * min(4.0, max(1.0, load))


def run_cases(prefix_cmd, env, timeout, root='', launch_env=True):
    results = {}
    for name, argv in CASES:
        retried = None
        for attempt in range(2):
            w = workdir()
            args = [a.replace('{W}', w) for a in argv]
            # Sable's sandbox writes only the data container: the work directory is it
            e = dict(env, SABLE_SIM_HOME=w) if root and launch_env else env
            try:
                r = subprocess.run(prefix_cmd(args), env=e, capture_output=True,
                                   timeout=load_timeout(timeout), cwd=w)
                status, out, err = r.returncode, r.stdout, r.stderr
            except subprocess.TimeoutExpired as e:
                status, out, err = 'timeout', e.stdout or b'', e.stderr or b''
            if status != 'timeout' or attempt == 1:
                break
            # one more try, on record: a second timeout is a hang, and the
            # first one's stderr says where it stopped
            retried = err.decode('utf-8', 'replace')[-2000:]
            print(f'{name}: timeout, retrying', file=sys.stderr)
            shutil.rmtree(w, ignore_errors=True)
        results[name] = {
            'retried_after_timeout': retried,
            'argv': argv,
            'status': status,
            # argv[0] is the runtime path on the Simulator, the host path under Sable
            'stdout': out.decode('utf-8', 'replace').replace(w, '{W}').replace(root + '/', '/') if root
            else out.decode('utf-8', 'replace').replace(w, '{W}'),
            'stderr': err.decode('utf-8', 'replace').replace(w, '{W}').replace(root + '/', '/') if root
            else err.decode('utf-8', 'replace').replace(w, '{W}'),
            'files': snapshot(w),
        }
        shutil.rmtree(w, ignore_errors=True)
        print(f'{name}: {status}', file=sys.stderr)
    return results


SABLE_NOISE = re.compile(r'^\[sable \d+\] .*\n?', re.M)


def normalize(text):
    text = SABLE_NOISE.sub('', text)
    text = re.sub(r'0x[0-9a-fA-F]{6,}', '0xADDR', text)
    text = re.sub(r'\b(pid|PID)[ =:]+\d+', r'\1 N', text)
    text = re.sub(r'\[\d+\]', '[N]', text)
    text = re.sub(r'\d{4}-\d\d-\d\d[ T]\d\d:\d\d:\d\d(\.\d+)?([+-]\d{4})?', 'DATETIME', text)
    text = re.sub(r'/(private/)?(var|tmp)/[^\s:]*/kc\.[A-Za-z0-9_]+', '{W}', text)
    return text


def df_shape(text):
    # filesystem sizes are the host's: compare the header words and the
    # column count only
    lines = text.splitlines()
    return '\n'.join([' '.join(lines[0].split())] + [str(len(l.split())) for l in lines[1:]]) if lines else text


def compare(a, b):
    rows = []
    for name, _ in CASES:
        x, y = a.get(name), b.get(name)
        if x is None or y is None:
            rows.append((name, False, ['missing on one side']))
            continue
        why = []
        if x['status'] != y['status']:
            why.append(f"status {x['status']} vs {y['status']}")
        for stream in ('stdout', 'stderr'):
            p, q = normalize(x[stream]), normalize(y[stream])
            if name.startswith('df'):
                p, q = df_shape(p), df_shape(q)
            if p != q:
                why.append(stream)
        if x.get('files') != y.get('files'):
            why.append(f"files {x.get('files')} vs {y.get('files')}")
        rows.append((name, not why, why))
    return rows


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest='op', required=True)
    o = sub.add_parser('oracle')
    o.add_argument('--device', required=True)
    o.add_argument('--root', required=True)
    o.add_argument('--out', required=True)
    s = sub.add_parser('sable')
    s.add_argument('--sable', required=True)
    s.add_argument('--root', required=True)
    s.add_argument('--out', required=True)
    d = sub.add_parser('diff')
    d.add_argument('sim')
    d.add_argument('sable')
    d.add_argument('--report')
    d.add_argument('--show', action='store_true', help='print the differing outputs')
    d.add_argument('--known', default='', help='cases known to differ (comma-separated): reported, not failed')
    a = ap.parse_args()
    if a.op == 'oracle':
        env = dict(os.environ, DEVELOPER_DIR=DEV)
        links = tempfile.mkdtemp(prefix='kcbin.')
        for _, argv in CASES:
            dst = links + argv[0]
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            if not os.path.lexists(dst):
                os.symlink(a.root + argv[0], dst)
        res = run_cases(lambda args: ['xcrun', 'simctl', 'spawn', a.device, links + args[0]] + args[1:], env, 60,
                        root=links, launch_env=False)
        shutil.rmtree(links, ignore_errors=True)
        json.dump({'runner': 'simulator', 'cases': res}, open(a.out, 'w'), indent=1)
    elif a.op == 'sable':
        env = dict(os.environ)
        res = run_cases(lambda args: [a.sable, 'sim', '--root', a.root, a.root + args[0]] + args[1:], env, 120,
                        root=a.root)
        json.dump({'runner': 'sable', 'cases': res}, open(a.out, 'w'), indent=1)
    else:
        sim, sab = json.load(open(a.sim))['cases'], json.load(open(a.sable))['cases']
        rows = compare(sim, sab)
        known = {k for k in a.known.split(',') if k}
        ok = sum(1 for r in rows if r[1])
        unknown = [r[0] for r in rows if not r[1] and r[0] not in known]
        lines = [f'# Kernel conformance: {ok}/{len(rows)} cases match the real Simulator', '',
                 '| case | result |', '|---|---|']
        for name, good, why in rows:
            tag = ' (known)' if name in known else ''
            lines.append(f"| {name} | {'match' if good else 'differs' + tag + ': ' + ', '.join(why)} |")
        text = '\n'.join(lines) + '\n'
        print(text)
        if a.report:
            open(a.report, 'w').write(text)
        if a.show:
            for name, good, why in rows:
                if not good and name in sim and name in sab:
                    for stream in ('stdout', 'stderr'):
                        p, q = normalize(sim[name][stream]), normalize(sab[name][stream])
                        if p != q:
                            print(f'--- {name} {stream} (simulator)\n{p[:1500]}\n--- {name} {stream} (sable)\n{q[:1500]}')
        for side, cases in (('simulator', sim), ('sable', sab)):
            for name, c in cases.items():
                if c.get('retried_after_timeout') is not None:
                    print(f'note: {name} timed out once on {side} and was run again; '
                          f'first attempt stderr tail:\n{c["retried_after_timeout"][-800:]}')
        if unknown:
            print('unexpected differences: ' + ', '.join(unknown))
        sys.exit(1 if unknown else 0)


if __name__ == '__main__':
    main()
