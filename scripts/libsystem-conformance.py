#!/usr/bin/env python3
"""Differential conformance of Sable's libsystem_kernel, libsystem_platform and
libsystem_pthread against Apple's, on the real iOS Simulator (a Mac with Xcode
and an iOS runtime; the lab's EC2 Mac host for the published numbers).

  python3 scripts/libsystem-conformance.py [--out DIR] [--libs DIR] [--device UDID]

Two programs from modules/sable/libsystem/conformance run in the Simulator,
each once with Apple's libraries and once with Sable's (the signed copies of
--libs, default modules/sable/libsystem/bin, through
SIMCTL_CHILD_DYLD_LIBRARY_PATH):

- generic.c calls every exported function under four argument profiles in a
  forked child, and reads every exported datum. The Apple and Sable runs are
  each made twice: a result that changes between two runs of the same
  library (pids, addresses, times) is compared by class only (success, -1,
  error number, kern_return_t, signal, timeout).
- semantic.c runs chosen inputs and threading tests and prints lines that do
  not depend on addresses or time; they must be identical.

The report (DIR/report.md, DIR/summary.json) gives, per library: Apple's
exports, how many Sable exports, how many each test exercised, how many are
identical, and every difference.
"""
import argparse
import collections
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CONF = os.path.join(ROOT, 'modules/sable/libsystem/conformance')
DEV = os.environ.get('DEVELOPER_DIR', '/Applications/Xcode.app/Contents/Developer')
ENV = dict(os.environ, DEVELOPER_DIR=DEV)
LIBS = ('kernel', 'platform', 'pthread')
PROFILES = ('zero', 'ones', 'buf', 'self')


def run(cmd, **kw):
    return subprocess.run(cmd, env=kw.pop('env', ENV), check=kw.pop('check', True), **kw)


def build(out):
    exes = {}
    for prog in ('generic', 'semantic'):
        exe = os.path.join(out, prog)
        run(['xcrun', '--sdk', 'iphonesimulator', 'clang', '-arch', 'arm64', '-mios-simulator-version-min=17.0', '-O1',
             '-w', os.path.join(CONF, prog + '.c'), '-o', exe])
        exes[prog] = exe
    return exes


def build_apps(out):
    """store_tool (fixtures/sim: SQLite and Core Data stores) and the build corpus's
    SwiftDataTemplate (xcodebuild), the persistence real apps use"""
    exe = os.path.join(out, 'store_tool')
    run(['xcrun', '--sdk', 'iphonesimulator', 'clang', '-arch', 'arm64', '-mios-simulator-version-min=17.0', '-fobjc-arc',
         '-O1', '-framework', 'Foundation', '-framework', 'CoreData', '-lsqlite3',
         os.path.join(ROOT, 'modules/sable/fixtures/sim/store_tool.m'), '-o', exe])
    proj = os.path.join(ROOT, 'modules/sable-build/corpus/SwiftDataTemplate')
    dd = os.path.join(out, 'derived')
    r = run(['xcodebuild', '-project', os.path.join(proj, 'SwiftDataTemplate.xcodeproj'), '-scheme', 'SwiftDataTemplate',
             '-sdk', 'iphonesimulator', '-arch', 'arm64', '-configuration', 'Debug', '-derivedDataPath', dd,
             'CODE_SIGNING_ALLOWED=NO', 'build'], capture_output=True, check=False)
    app = os.path.join(dd, 'Build/Products/Debug-iphonesimulator/SwiftDataTemplate.app')
    return exe, app if r.returncode == 0 and os.path.isdir(app) else None


def app_store_run(udid, app, libs):
    """Launch SwiftDataTemplate; after a few seconds: still running, and its
    SwiftData store created and non-empty"""
    bid = 'dev.sable.corpus.SwiftDataTemplate'
    run(['xcrun', 'simctl', 'uninstall', udid, bid], check=False, capture_output=True)
    run(['xcrun', 'simctl', 'install', udid, app])
    env = dict(ENV)
    if libs:
        env['SIMCTL_CHILD_DYLD_LIBRARY_PATH'] = libs
    r = subprocess.run(['xcrun', 'simctl', 'launch', udid, bid], env=env, capture_output=True, text=True, check=False)
    time.sleep(8)
    alive = subprocess.run(['xcrun', 'simctl', 'spawn', udid, 'launchctl', 'list'], env=ENV, capture_output=True,
                           text=True, check=False).stdout.count(bid) > 0
    data = run(['xcrun', 'simctl', 'get_app_container', udid, bid, 'data'], capture_output=True, text=True,
               check=False).stdout.strip()
    store = os.path.join(data, 'Library/Application Support/default.store')
    size = os.path.getsize(store) if os.path.exists(store) else -1
    run(['xcrun', 'simctl', 'terminate', udid, bid], check=False, capture_output=True)
    return f'launch={r.returncode == 0} running={alive} store-created={size >= 0} store-non-empty={size > 0}'


def signed_libs(src, out):
    d = os.path.join(out, 'sable-libs')
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    for lib in LIBS:
        shutil.copy(os.path.join(src, f'libsystem_{lib}.dylib'), d)
    run(['codesign', '-s', '-', '-f'] + [os.path.join(d, f'libsystem_{lib}.dylib') for lib in LIBS],
        capture_output=True)
    return d


def make_device():
    d = json.loads(run(['xcrun', 'simctl', 'list', '-j'], capture_output=True).stdout)
    rts = [r for r in d['runtimes'] if r.get('isAvailable') and r['identifier'].startswith('com.apple.CoreSimulator.SimRuntime.iOS')]
    if not rts:
        sys.exit('no iOS Simulator runtime is installed')
    rt = max(rts, key=lambda r: [int(x) for x in r['version'].split('.')])
    types = [t for t in rt.get('supportedDeviceTypes', []) if t.get('productFamily') == 'iPhone']
    if not types:
        sys.exit(f'{rt["name"]}: no iPhone device type')
    udid = run(['xcrun', 'simctl', 'create', f'libsystem-conformance-{os.getpid()}', types[-1]['identifier'],
                rt['identifier']], capture_output=True, text=True).stdout.strip()
    run(['xcrun', 'simctl', 'boot', udid])
    return udid, rt


def spawn(udid, exe, args, libs, timeout):
    env = dict(ENV)
    if libs:
        env['SIMCTL_CHILD_DYLD_LIBRARY_PATH'] = libs
    r = subprocess.run(['xcrun', 'simctl', 'spawn', udid, exe] + args, env=env, capture_output=True, text=True,
                       timeout=timeout, check=False)
    return r.stdout, r.returncode


def generic_run(udid, exe, libs, save, shards=6):
    exports = os.path.join(CONF, 'apple-exports.txt')
    profiles = os.path.join(CONF, 'profiles.txt')
    with concurrent.futures.ThreadPoolExecutor(shards) as pool:
        outs = list(pool.map(lambda i: spawn(udid, exe, [exports, profiles, f'--shard={i}/{shards}'], libs, 1800)[0],
                             range(shards)))
    text = ''.join(outs)
    with open(save, 'w') as f:
        f.write(text)
    return parse_generic(text)


def parse_generic(text):
    d = {}
    for line in text.splitlines():
        f = line.split()
        if len(f) < 3 or f[0] not in LIBS:
            continue
        key = (f[0], f[1])
        if f[2] in PROFILES:
            d.setdefault(key, {})[f[2]] = ' '.join(f[3:])
        else:
            d.setdefault(key, {})['-'] = ' '.join(f[2:])
    return d


def norm(v):
    """an int result is compared on its low 32 bits; data on its low 4 bytes when the rest differs"""
    m = re.match(r'ret=([0-9a-f]+) (.*)', v or '')
    if m:
        return f'ret32={int(m.group(1), 16) & 0xffffffff:x} {m.group(2)}'
    return v


def cls(v):
    if v is None:
        return None
    if v.startswith('ret='):
        p = dict(x.split('=') for x in v.split())
        if not re.fullmatch(r'[0-9a-f]+', p['ret']):
            return f'ret:{p["ret"]} errno={p["errno"]}'
        r = int(p['ret'], 16) & 0xffffffff
        if r == 0:
            c = '0'
        elif r == 0xffffffff:
            c = '-1'
        elif r < 0x80000000:
            c = 'positive'
        elif (r >> 24) in (0x10, 0xff):
            c = 'kern_return'
        else:
            c = 'other'
        return f'ret:{c} errno={p["errno"]}'
    if v.startswith('data='):
        return 'data'
    return v


def directives():
    """profiles.txt: `void NAME` (no result: x0 is not compared), `time NAME` (a clock: only success compared)"""
    d = collections.defaultdict(set)
    for line in open(os.path.join(CONF, 'profiles.txt')):
        p = line.split()
        if len(p) >= 2 and p[0] in ('void', 'time', 'skip'):
            d[p[0]].add(p[1])
    return d


def strip_ret(v, how):
    if not v or not v.startswith('ret='):
        return v
    return re.sub(r'^ret=[0-9a-f]+', 'ret=*' if how == 'void' else 'ret=T', v)


def compare_generic(a1, a2, m1, m2):
    """per symbol: status, and per-profile notes for differences"""
    res = {}
    dirs = directives()
    for key in sorted(set(a1) | set(m1)):
        pa1, pa2, pm1, pm2 = (x.get(key, {}) for x in (a1, a2, m1, m2))
        if pa1.get('-') == 'missing' or not pa1:
            res[key] = ('apple-absent', [])
            continue
        if pm1.get('-') == 'missing' or not pm1:
            res[key] = ('missing', [])
            continue
        if pa1.get('-') == 'skip':
            res[key] = ('skip', [])
            continue
        diffs, kinds = [], set()
        for prof in sorted(set(pa1) | set(pm1)):
            x1, x2, y1, y2 = pa1.get(prof), pa2.get(prof), pm1.get(prof), pm2.get(prof)
            for how in ('void', 'time'):
                if key[1] in dirs[how]:
                    x1, x2, y1, y2 = (strip_ret(v, how) for v in (x1, x2, y1, y2))
            if x1 == x2 and y1 == y2:
                same = norm(x1) == norm(y1)
                if not same and prof == '-' and x1 and y1:
                    same = x1[-8:] == y1[-8:]  # a 4-byte datum
                kinds.add('exact' if same else 'diff')
            else:
                same = cls(x1) == cls(y1) and cls(x2) == cls(y2)
                kinds.add('class' if same else 'diff')
            if not same:
                diffs.append(f'{prof}: apple {x1} | sable {y1}')
        res[key] = ('differs' if 'diff' in kinds else 'identical', diffs)
    return res


def semantic_run(udid, exe, libs):
    out, rc = spawn(udid, exe, [], libs, 900)
    return out, rc


def semantic_sections(text):
    secs, cur = {}, None
    for line in text.splitlines():
        if line.startswith('== '):
            cur = line[3:]
            secs[cur] = {'covers': [], 'lines': []}
        elif cur and line.startswith('covers: '):
            secs[cur]['covers'] = line[8:].split()
        elif cur:
            secs[cur]['lines'].append(line)
    return secs


def report(out, gen, sem_a, sem_m, rc_a, rc_m, rt, libs_dir):
    sa, sm = semantic_sections(sem_a), semantic_sections(sem_m)
    sem_status = {}
    sem_diffs = {}
    for name, s in sa.items():
        m = sm.get(name, {'lines': []})
        ok = s['lines'] == m['lines']
        if not ok:
            la, lm = s['lines'], m['lines']
            d = [f'apple: {x} | sable: {y}' for x, y in zip(la, lm) if x != y]
            if len(la) != len(lm):
                d.append(f'{len(la)} lines from Apple, {len(lm)} from Sable')
            sem_diffs[name] = d
        for sym in s['covers']:
            sem_status.setdefault(sym, set()).add(ok)
    per = {}
    for lib in LIBS:
        syms = {k[1]: v for k, v in gen.items() if k[0] == lib}
        c = collections.Counter(st for st, _ in syms.values())
        present = [n for n, (st, _) in syms.items() if st != 'apple-absent']
        sem_cov = [n for n in present if n in sem_status]
        sem_ok = [n for n in sem_cov if all(sem_status[n])]
        ident = [n for n in present if syms[n][0] == 'identical' and all(sem_status.get(n, {True}))]
        per[lib] = {
            'apple_exports': len(present),
            'sable_exports': len(present) - c['missing'],
            'generic_exercised': c['identical'] + c['differs'],
            'generic_identical': c['identical'],
            'skipped': c['skip'],
            'semantic_covered': len(sem_cov),
            'semantic_identical': len(sem_ok),
            'identical_overall': len(ident),
            'differs': sorted(n for n in present if syms[n][0] == 'differs' or not all(sem_status.get(n, {True}))),
            'missing': sorted(n for n in present if syms[n][0] == 'missing'),
            'apple_absent': sorted(n for n, (st, _) in syms.items() if st == 'apple-absent'),
        }
    summary = {'runtime': f'{rt["name"]} ({rt["buildversion"]})' if rt else None, 'libs': libs_dir, 'libraries': per,
               'semantic_lines': {'apple': len(sem_a.splitlines()), 'sable': len(sem_m.splitlines())},
               'semantic_exit': {'apple': rc_a, 'sable': rc_m}, 'semantic_differences': sem_diffs}
    with open(os.path.join(out, 'summary.json'), 'w') as f:
        json.dump(summary, f, indent=1)
    with open(os.path.join(out, 'report.md'), 'w') as f:
        f.write(f'# libsystem conformance: Sable vs Apple ({summary["runtime"]})\n\n')
        f.write('| library | Apple exports | Sable exports | generic: exercised | generic: identical | skipped | '
                'semantic: covered | semantic: identical | identical overall |\n|---|---|---|---|---|---|---|---|---|\n')
        for lib in LIBS:
            p = per[lib]
            f.write(f'| libsystem_{lib} | {p["apple_exports"]} | {p["sable_exports"]} | {p["generic_exercised"]} | '
                    f'{p["generic_identical"]} | {p["skipped"]} | {p["semantic_covered"]} | {p["semantic_identical"]} | '
                    f'{p["identical_overall"]} |\n')
        f.write(f'\nSemantic program: {summary["semantic_lines"]["apple"]} lines from Apple, '
                f'{summary["semantic_lines"]["sable"]} from Sable; {len(sem_diffs)} sections differ.\n')
        for name, d in sem_diffs.items():
            f.write(f'\n## semantic {name}\n\n' + ''.join(f'- {x}\n' for x in d[:50]))
        for lib in LIBS:
            f.write(f'\n## libsystem_{lib}: differences\n\n')
            for n in per[lib]['differs']:
                notes = gen.get((lib, n), ('', []))[1]
                f.write(f'- `{n}`' + (': ' + '; '.join(notes[:4]) if notes else ' (semantic)') + '\n')
            if per[lib]['missing']:
                f.write(f'\nMissing in Sable: {" ".join(per[lib]["missing"])}\n')
            if per[lib]['apple_absent']:
                f.write(f'\nIn the SDK\'s export list but absent from the runtime\'s library: '
                        f'{" ".join(per[lib]["apple_absent"])}\n')
    return summary


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--out', default=os.path.join(tempfile.gettempdir(), 'libsystem-conformance'))
    ap.add_argument('--libs', default=os.path.join(ROOT, 'modules/sable/libsystem/bin'))
    ap.add_argument('--device', help='a booted Simulator device (default: a new one, deleted afterwards)')
    ap.add_argument('--compare-only', action='store_true', help='compare the raw outputs already in --out')
    o = ap.parse_args()
    if o.compare_only:
        runs = {n: parse_generic(open(os.path.join(o.out, f'generic-{n}.txt')).read())
                for n in ('apple1', 'apple2', 'sable1', 'sable2')}
        sem_a = open(os.path.join(o.out, 'semantic-apple.txt')).read()
        sem_m = open(os.path.join(o.out, 'semantic-sable.txt')).read()
        gen = compare_generic(runs['apple1'], runs['apple2'], runs['sable1'], runs['sable2'])
        report(o.out, gen, sem_a, sem_m, None, None, None, o.libs)
        print(open(os.path.join(o.out, 'report.md')).read().split('\n## ')[0])
        return 0
    os.makedirs(o.out, exist_ok=True)
    t0 = time.monotonic()
    exes = build(o.out)
    libs = signed_libs(o.libs, o.out)
    udid, rt, made = o.device, None, False
    if not udid:
        udid, rt = make_device()
        made = True
    try:
        runs = {}
        for name, l in (('apple1', None), ('apple2', None), ('sable1', libs), ('sable2', libs)):
            runs[name] = generic_run(udid, exes['generic'], l, os.path.join(o.out, f'generic-{name}.txt'))
        sem_a, rc_a = semantic_run(udid, exes['semantic'], None)
        sem_m, rc_m = semantic_run(udid, exes['semantic'], libs)
        store_exe, sd_app = build_apps(o.out)
        st_a, _ = spawn(udid, store_exe, [], None, 600)
        st_m, _ = spawn(udid, store_exe, [], libs, 600)
        sem_a += '== store_tool\ncovers: \n' + st_a
        sem_m += '== store_tool\ncovers: \n' + st_m
        # the runtime's own tools, run with each library set: their exit status
        for tool in (['launchctl', 'list'], ['launchctl', 'print', 'system']):
            ra = spawn(udid, tool[0], tool[1:], None, 120)[1]
            rm = spawn(udid, tool[0], tool[1:], libs, 120)[1]
            sem_a += f'== tool {" ".join(tool)}\ncovers: \nexit {ra}\n'
            sem_m += f'== tool {" ".join(tool)}\ncovers: \nexit {rm}\n'
        if sd_app:
            sem_a += '== SwiftDataTemplate\ncovers: \n' + app_store_run(udid, sd_app, None) + '\n'
            sem_m += '== SwiftDataTemplate\ncovers: \n' + app_store_run(udid, sd_app, libs) + '\n'
        for name, text in (('semantic-apple.txt', sem_a), ('semantic-sable.txt', sem_m)):
            open(os.path.join(o.out, name), 'w').write(text)
        gen = compare_generic(runs['apple1'], runs['apple2'], runs['sable1'], runs['sable2'])
        s = report(o.out, gen, sem_a, sem_m, rc_a, rc_m, rt, o.libs)
    finally:
        if made:
            subprocess.run(['xcrun', 'simctl', 'shutdown', udid], env=ENV, capture_output=True)
            subprocess.run(['xcrun', 'simctl', 'delete', udid], env=ENV, capture_output=True)
    print(open(os.path.join(o.out, 'report.md')).read().split('\n## ')[0])
    print(f'{o.out}/report.md ({time.monotonic() - t0:.0f} s)')
    return 0 if all(not s['libraries'][l]['missing'] for l in LIBS) else 1


if __name__ == '__main__':
    sys.exit(main())
