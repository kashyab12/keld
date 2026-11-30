"""Run in a dedicated, network-isolated container with the lab's FirstFrame artifacts."""
import json
import os
import resource
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace

import competitive as c

home = Path('/bench/home')
runtime = home / 'apple/runtimes/ios-27-2'
cache = runtime / 'cache'
url = 'http://127.0.0.1:21750'
app = '/lab/FirstFrame.app'
binary = '/lab/target/release/sable'
mode = sys.argv[1]
def event(kind, **data):
    print(json.dumps(dict(kind=kind, **data)), flush=True)

start = time.monotonic()
runtime.mkdir(parents=True)
types = home / 'apple/devicetypes'
types.mkdir()
(types / 'iPhone 18 Pro.simdevicetype').symlink_to('/dtype')
(runtime/'runtime.json').write_bytes(Path('/lab/runtime.json').read_bytes())
if mode == 'indexed':
    # Same indexer the public runtime importer runs. Never copy the runtime.
    files = sorted(Path('/sim/root/System/Library/Caches/com.apple.dyld').glob('dyld_sim_shared_cache_arm64*'))
    files = [str(f) for f in files if f.suffix not in ('.map', '.atlas')]
    res = subprocess.run([binary, 'sim', '--index-patches', str(cache), *files], capture_output=True, text=True, check=True)
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    event('index', output=res.stdout, stderr=res.stderr, user_s=usage.ru_utime, system_s=usage.ru_stime, minor_faults=usage.ru_minflt, major_faults=usage.ru_majflt, blocks_in=usage.ru_inblock)
event('prepare', ms=c.elapsed(start))
os.environ.update(SABLE_HOME=str(home), SABLE_ENGINE_BIN=binary, SABLE_TIMING='1')
daemon = subprocess.Popen([binary,'daemon','--listen','127.0.0.1:21750'], stderr=open('/bench/daemon.log','w'))
req = c.request
def capture(method, path):
    if method == 'DELETE':
        dev = path.split('/')[-1]
        for pidfile in (home/'zygote').glob('*.pid'):
            proc = Path('/proc') / pidfile.read_text().strip()
            fields = (proc / 'stat').read_text().split(') ')[1].split()
            data = dict(minor_faults=int(fields[7]),major_faults=int(fields[9]),
                        user_ticks=int(fields[11]),system_ticks=int(fields[12]),
                        ticks_per_second=os.sysconf('SC_CLK_TCK'))
            for fname in ('io','schedstat'):
                try: data[fname]=(proc/fname).read_text().strip()
                except OSError as err: data[fname]=str(err)
            event('template-process', device=dev, **data)
        for log in sorted((home/'devices'/dev/'logs').glob('*.log')):
            event('device-log', device=dev, log=log.name, lines=log.read_text(errors='replace').splitlines())
def wrapped(addr, method, path, *args, **kwargs):
    capture(method, path)
    return req(addr, method, path, *args, **kwargs)
c.request = wrapped
try:
    for _ in range(200):
        if (home/'sabled.json').exists(): break
        if daemon.poll() is not None: raise RuntimeError('daemon exited')
        time.sleep(.05)
    status = c.app(SimpleNamespace(count=3, addr=url, runtime='ios-27-2', app=app))
    # Keep the first phone blue while launching an independent fresh phone.
    bases = []
    states = []
    try:
        for _ in range(2):
            dev = req(url,'POST','/v1/devices',dict(name='isolation-'+str(_),runtime='ios-27-2'))
            base = '/v1/devices/'+dev['id']
            bases.append(base)
            req(url,'POST',base+'/boot',{})
            req(url,'POST',base+'/apps',{'path':app})
            req(url,'POST',base+'/apps/dev.sable.FirstFrame/launch',{})
            states.append(c.frame(url,base,[0,0,255,255]))
            if len(bases)==1:
                req(url,'POST',base+'/tap',dict(x=100,y=437,settle=False))
                states.append(c.frame(url,base,[255,0,0,255]))
        states.append(c.frame(url,bases[0],[255,0,0,255]))
        states.append(c.frame(url,bases[1],[0,0,255,255]))
        event('isolation', devices=bases, states=states)
    finally:
        for base in bases: req(url,'DELETE',base)
    event('cleanup', devices=req(url,'GET','/v1/devices'))
    for log in sorted((home/'zygote').glob('*.log')):
        event('template-log',lines=log.read_text(errors='replace').splitlines())
    event('patches', files=[dict(name=p.name,bytes=p.stat().st_size,mtime_ns=p.stat().st_mtime_ns) for p in sorted(cache.glob('patch-*'))])
finally:
    daemon.terminate()
    daemon.wait(timeout=10)
sys.exit(status)
