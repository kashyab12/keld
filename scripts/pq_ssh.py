"""Post-quantum SSH for every connection the repo's scripts make.

Every ssh and rsync -e ssh call starts with `command()`. Every session then uses the
mlkem768x25519-sha256 key exchange, and ssh-mldsa44-ed25519 host and login keys,
or fails. It never falls back to curve25519/ECDH, and never trusts an Ed25519,
ECDSA or RSA host key. 256-bit elliptic curves (X25519, Ed25519, P-256) alone
are no longer trusted (NSA advisory, 2026-12-02; words.filippo.io/nsa-advisory).
The hybrids keep X25519/Ed25519 only alongside ML-KEM/ML-DSA. Encryption is
limited to ChaCha20-Poly1305 and AES-256-GCM, including the Mac stopgap and hop.

ssh-mldsa44-ed25519 needs OpenSSH 10.6, which renamed the experimental
ssh-mldsa44-ed25519@openssh.com of 10.4/10.5. Clients come from Homebrew
(`brew install openssh`) or scripts/openssh-pq.sh (CI). Lab and fleet Linux boxes
build OpenSSH 10.6 at boot (`server_bootstrap`) and run only it.

One stopgap, `stopgap=True`: the EC2 Mac host's sshd is Apple's OpenSSH 10.5,
which can't be replaced on a shared dedicated host. It has ML-KEM but only the
experimental ML-DSA name. There, logins use an RSA-4096 key and the host proves
itself with its RSA-3072 key, both signing with rsa-sha2-512. RSA of 3072 bits
or more is an acceptable interim choice under the same advisory. The key
exchange stays ML-KEM.
"""
import functools
import os
from pathlib import Path
import shlex
import subprocess

CIPHERS = 'chacha20-poly1305@openssh.com,aes256-gcm@openssh.com'
KEX = 'mlkem768x25519-sha256'
KEY = 'ssh-mldsa44-ed25519'
STOPGAP_KEY = 'rsa-sha2-512'
STOPGAP_RSA_BITS = 3072
# The Mac host's own client (Homebrew), for its hop to the Linux boxes.
MAC_HOST_SSH = '/opt/homebrew/opt/openssh/bin/ssh'
CANDIDATES = ('ssh', '/opt/homebrew/opt/openssh/bin/ssh', '/usr/local/opt/openssh/bin/ssh', '/opt/openssh-pq/bin/ssh')


def _knows(ssh):
    try:
        q = lambda what: subprocess.run([ssh, '-Q', what], capture_output=True, text=True, timeout=10).stdout.split()
        return KEX in q('kex') and KEY in q('key')
    except (OSError, subprocess.TimeoutExpired):
        return False


@functools.cache
def client():
    """An ssh that has KEX and KEY: $PQ_SSH, else the first of CANDIDATES that does."""
    if os.environ.get('PQ_SSH'):
        if not _knows(os.environ['PQ_SSH']):
            raise SystemExit(f'PQ_SSH={os.environ["PQ_SSH"]} lacks {KEX} or {KEY}: it must be OpenSSH 10.6 or newer')
        return os.environ['PQ_SSH']
    for c in CANDIDATES:
        if _knows(c):
            return c
    raise SystemExit(f'no ssh here has {KEX} and {KEY} (OpenSSH 10.6+). Install one: `brew install openssh`, '
                     'or `sh scripts/openssh-pq.sh client PREFIX` and set PQ_SSH=PREFIX/bin/ssh')


def keygen():
    return str(Path(client()).with_name('ssh-keygen')) if '/' in client() else 'ssh-keygen'


def options(stopgap=False):
    """The pinned -o options. stopgap=True: RSA keys (rsa-sha2-512, 3072 bits or more) for an
    sshd that can't have ML-DSA; the key exchange is ML-KEM either way."""
    sig = STOPGAP_KEY if stopgap else KEY
    return ['-o', 'Ciphers=' + CIPHERS, '-o', 'KexAlgorithms=' + KEX, '-o', 'HostKeyAlgorithms=' + sig, '-o', 'PubkeyAcceptedAlgorithms=' + sig,
            '-o', 'CASignatureAlgorithms=' + sig, '-o', 'IdentitiesOnly=yes',
            *(['-o', f'RequiredRSASize={STOPGAP_RSA_BITS}'] if stopgap else [])]


def command(stopgap=False):
    """argv prefix: this machine's post-quantum ssh and the pinned options."""
    return [client(), *options(stopgap)]


def new_key(path, stopgap=False):
    """A login key: ssh-mldsa44-ed25519, or RSA-4096 for the stopgap."""
    kind = ['-t', 'rsa', '-b', '4096'] if stopgap else ['-t', 'mldsa44-ed25519']
    subprocess.run([keygen(), '-q', *kind, '-N', '', '-f', str(path)], check=True)


def mac_host_command():
    """The ssh command line for the EC2 Mac host's hop to a Linux box (shell text)."""
    return ' '.join(shlex.quote(a) for a in [MAC_HOST_SSH, *options()])


def server_bootstrap(pubkey, user='ubuntu'):
    """User-data lines (bash, as root) that build OpenSSH 10.6 and make it the box's only sshd,
    with PUBKEY (ssh-mldsa44-ed25519) as USER's login key. EC2's key pairs take only RSA and
    Ed25519, so the key goes in here instead of --key-name."""
    script = (Path(__file__).resolve().parent / 'openssh-pq.sh').read_text()
    return (f"apt-get install -y -qq build-essential curl ca-certificates zlib1g-dev libssl-dev libpam0g-dev\n"
            f"cat > /root/openssh-pq.sh <<'OPENSSH_PQ'\n{script}OPENSSH_PQ\n"
            f"sh /root/openssh-pq.sh server {shlex.quote(user)} {shlex.quote(pubkey.strip())}\n")
