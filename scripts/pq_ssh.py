"""Post-quantum key exchange for every SSH connection the repo's scripts make.

Each ssh, scp and rsync -e ssh call takes `options()` (or, for an ssh command run on
another host, `shell_options()`), so a session agrees on a hybrid post-quantum
key exchange or fails. It never falls back to curve25519 or ECDH alone.

The client offers only the names it knows, because OpenSSH exits with "Bad SSH2
KexAlgorithms" when an option names one it doesn't. Older clients need the
@openssh.com name: OpenSSH 9.6 (Ubuntu 24.04, GitHub's ubuntu-24.04 runner)
knows only sntrup761x25519-sha512@openssh.com. OpenSSH 9.9 added
mlkem768x25519-sha256 and the plain sntrup name. A client that knows none of
the three refuses to connect.

Login keys stay Ed25519. Released OpenSSH has no post-quantum signature key type,
and nobody can forge a signature later against recorded traffic, so the key
exchange is the only part harvest-now-decrypt-later can attack.
"""
import functools
import subprocess

KEX = ('mlkem768x25519-sha256', 'sntrup761x25519-sha512', 'sntrup761x25519-sha512@openssh.com')


@functools.cache
def options(ssh='ssh'):
    """['-o', 'KexAlgorithms=...'] for this machine's ssh: the names from KEX it knows."""
    known = subprocess.run([ssh, '-Q', 'kex'], capture_output=True, text=True).stdout.split()
    names = [k for k in KEX if k in known]
    if not names:
        raise SystemExit(f'{ssh} knows none of {", ".join(KEX)}: install OpenSSH 8.5 or newer '
                         '(scripts/pq_ssh.py refuses SSH without a post-quantum key exchange)')
    return ('-o', 'KexAlgorithms=' + ','.join(names))


def shell_options():
    """The same option as shell text, for an ssh command that runs on another host:
    that host's ssh picks the names it knows. If it knows none, KexAlgorithms is
    empty and ssh refuses to start."""
    pattern = '|'.join(k.replace('.', r'\.') for k in KEX)
    return f'-o KexAlgorithms="$(ssh -Q kex | grep -xE \'{pattern}\' | paste -sd, -)"'
