import contextlib, json, os, pathlib, pwd, re, socket, subprocess, sys, time
import pq_ssh
W=pathlib.Path(__file__).resolve().parent
MAC=sys.platform=='darwin'
SSH=pq_ssh.client()
SSHD='/usr/sbin/sshd' if MAC else '/opt/openssh-pq/sbin/sshd'
CFG='/etc/ssh/sshd_config' if MAC else '/opt/openssh-pq/etc/sshd_config'
HOST='/etc/ssh/ssh_host_rsa_key' if MAC else '/opt/openssh-pq/etc/ssh_host_mldsa44_ed25519_key'
USER=pwd.getpwuid(os.getuid()).pw_name
KEY=W/'login'
KH=W/'known_hosts'
SIG=pq_ssh.STOPGAP_KEY if MAC else pq_ssh.KEY
results=[]
def run(args,**kw):
    return subprocess.run(args,capture_output=True,text=True,timeout=30,**kw)
def options(changes={}):
    a=pq_ssh.options(stopgap=MAC)
    for k,v in changes.items():
        for i,x in enumerate(a):
            if x.startswith(k+'='):
                a[i]=k+'='+v; break
        else: a.extend(['-o',k+'='+v])
    return a
def probe(label, changes={}, expect=0, needle=None, port=22, key=KEY):
    a=[SSH,*options(changes),'-vvv','-F','/dev/null','-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','UserKnownHostsFile='+str(KH),'-o','ConnectTimeout=5','-i',str(key),'-p',str(port),USER+'@127.0.0.1','true']
    r=run(a)
    lines=[x for x in r.stderr.splitlines() if any(k in x for k in ['kex: algorithm:','kex: host key algorithm:','cipher:','signing using','Authenticated to','no matching','Their offer:','Permission denied','Invalid key length','refused'])]
    print(label,'rc='+str(r.returncode),flush=True)
    for x in lines: print(' ',x,flush=True)
    ok=(r.returncode==0 if expect==0 else r.returncode!=0) and (not needle or needle in r.stderr)
    if expect==0:
        ok=ok and 'kex: algorithm: '+pq_ssh.KEX in r.stderr and 'kex: host key algorithm: '+SIG in r.stderr and 'signing using '+SIG in r.stderr
    results.append({'case':label,'passed':ok,'rc':r.returncode,'lines':lines})
    if not ok: raise RuntimeError(label+' unexpected result: '+r.stderr[-2500:])
    return r
print('platform',sys.platform,'machine',os.uname().machine,flush=True)
print(run([SSH,'-V']).stderr.strip(),flush=True)
eff=run(['sudo',SSHD,'-T','-f',CFG]); assert eff.returncode==0,eff.stderr
for line in eff.stdout.splitlines():
    if line.lower().split()[0] in ['ciphers','kexalgorithms','hostkeyalgorithms','pubkeyacceptedalgorithms','casignaturealgorithms','requiredrsasize','authorizedkeyscommand']:
        print(line,flush=True)
KH.write_text('127.0.0.1 '+pathlib.Path(HOST+'.pub').read_text())
for cipher in pq_ssh.CIPHERS.split(','):
    r=probe('accept '+cipher,{'Ciphers':cipher})
    assert r.stderr.count('cipher: '+cipher+' ')>=2
for cipher in ['aes128-gcm@openssh.com','aes128-ctr','aes192-ctr','aes256-ctr']:
    probe('server rejects '+cipher,{'Ciphers':cipher},expect=255,needle='no matching cipher found')
probe('server rejects classical KEX',{'KexAlgorithms':'curve25519-sha256'},expect=255,needle='no matching key exchange method found')
probe('server rejects Ed25519 host',{'HostKeyAlgorithms':'ssh-ed25519'},expect=255,needle='no matching host key type found')
if (W/'old-login').exists():
    probe('server rejects old Ed25519 user',{'PubkeyAcceptedAlgorithms':'ssh-ed25519'},expect=255,needle='Permission denied',key=W/'old-login')
if MAC:
    KG=str(pathlib.Path(SSH).with_name('ssh-keygen'))
    weak=W/'rsa2048'
    subprocess.run([KG,'-q','-t','rsa','-b','2048','-N','','-f',str(weak)],check=True)
    ak=pathlib.Path.home()/'.ssh/authorized_keys'; before=ak.read_bytes()
    with ak.open('ab') as f: f.write(weak.with_suffix('.pub').read_bytes())
    try:
        probe('server rejects RSA2048 user',{'RequiredRSASize':'1024'},expect=255,needle='Permission denied',key=weak)
        probe('server rejects RSA-SHA2-256',{'PubkeyAcceptedAlgorithms':'rsa-sha2-256'},expect=255,needle='Permission denied')
    finally:
        # Remove only the transient line, preserving any concurrent additions.
        added=weak.with_suffix('.pub').read_bytes()
        current=ak.read_bytes(); assert current.count(added)==1
        ak.write_bytes(current.replace(added,b'',1)); os.chmod(ak,0o600)
# Deliberately weak temporary server: proves the actual helper's policy rejects it.
# Listen only on loopback and a Thread port, never replace the running daemon.
port=21941
for cipher in ['aes128-gcm@openssh.com','aes128-ctr','aes192-ctr','aes256-ctr']:
    config=W/'weak_sshd_config'; pid=W/'weak_sshd.pid'; log=W/'weak_sshd.log'
    config.write_text(f'''Port {port}\nListenAddress 127.0.0.1\nHostKey {HOST}\nPidFile {pid}\nCiphers {cipher}\nKexAlgorithms {pq_ssh.KEX}\nHostKeyAlgorithms {SIG}\nPubkeyAcceptedAlgorithms {SIG}\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\n''')
    check=run(['sudo',SSHD,'-t','-f',str(config)]); assert check.returncode==0,check.stderr
    with socket.socket() as s: s.bind(('127.0.0.1',port))
    started=run(['sudo',SSHD,'-f',str(config),'-E',str(log)])
    assert started.returncode==0,started.stderr
    try:
        hostpub=pathlib.Path(HOST+'.pub').read_text()
        KH.write_text('127.0.0.1 '+hostpub+f'\n[127.0.0.1]:{port} '+hostpub)
        probe('client rejects '+cipher+' only server',expect=255,needle='no matching cipher found',port=port)
    finally:
        daemon=int(pid.read_text().strip())
        stopped=run(['sudo','kill','-TERM',str(daemon)]); assert stopped.returncode==0,stopped.stderr
        pid.unlink(missing_ok=True)
(W/'result.json').write_text(json.dumps(results,indent=2)+'\n')
print('PASS',len(results),'cases',flush=True)
