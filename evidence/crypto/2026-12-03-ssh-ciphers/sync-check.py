import io,json,os,pathlib,shlex,subprocess,sys,tarfile,types
repo=pathlib.Path.cwd()
sys.path.insert(0,str(repo/'scripts/lab')); import lab
kind=sys.argv[1]; target=kind+'-clean-pqcipher6b86'; st=lab.load(target)
W=pathlib.Path(os.environ['MAKO_THREAD_SCRATCH_DIR'])/'pq-ciphers'
OUT=pathlib.Path(os.environ['MAKO_THREAD_DATA_DIR'])/'pq-ciphers'
# Use lab.sync unchanged, bypass exactly its unrelated Rust build for this focused SSH gate.
# Archive creation, remote atomic replacement and synced-state tracking are lab.py's own path.
original=lab.remote
def focused_remote(state,cmd,**kw):
    if cmd.startswith('cd /lab/src && cargo build '):
        print('SKIP unrelated cargo build (SSH policy-only gate)',flush=True); return 0
    return original(state,cmd,**kw)
lab.remote=focused_remote
lab.sync(target,types.SimpleNamespace(ref='515fffb1bad94e868de52b2ee4d237f977f725e4',apple=False))
lab.remote=original
buf=io.BytesIO()
with tarfile.open(fileobj=buf,mode='w:gz') as t:
    for src,name in [(W/'verify.py','verify.py'),(repo/'scripts/pq_ssh.py','pq_ssh.py'),(pathlib.Path.home()/'.keld-lab/keys-linux/mldsa-key','login'),(pathlib.Path.home()/'.keld-lab/keys-linux/ssh-key','old-login')]:
        b=src.read_bytes(); ti=tarfile.TarInfo(name); ti.size=len(b); ti.mode=0o600; t.addfile(ti,io.BytesIO(b))
lab.remote(st,'umask 077; mkdir /tmp/pqcipher6b86; tar -xz -C /tmp/pqcipher6b86',input=buf.getvalue())
# Explicit lab.py ssh entry point as well as the same SSH transport used by sync.
cmd="set -e; uname -m; cat /lab/src/.lab-sha; cd /lab/src; python3 -m py_compile scripts/pq_ssh.py scripts/lab/lab.py scripts/lab/mac.py; sh -n scripts/openssh-pq.sh; bash -n scripts/baselines/macbox-ec2.sh; cd /tmp/pqcipher6b86; python3 verify.py"
r=subprocess.run([sys.executable,'scripts/lab/lab.py','ssh',kind,'--clean','--name','pqcipher6b86',cmd],capture_output=True,text=True)
(OUT/(kind+'-proof.log')).write_text(r.stdout+r.stderr)
print(r.stdout,flush=True)
if r.returncode: print(r.stderr,file=sys.stderr); sys.exit(r.returncode)
(OUT/(kind+'-cases.json')).write_bytes(lab.remote(st,'cat /tmp/pqcipher6b86/result.json'))
lab.remote(st,'rm -rf /tmp/pqcipher6b86')
