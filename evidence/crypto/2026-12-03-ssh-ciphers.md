# SSH cipher policy and old-key retirement

Verified on EC2 on 2026-12-03 UTC. Client/Linux-server code revision:
`515fffb1bad94e868de52b2ee4d237f977f725e4`, based on merged main
`541d7f4ab41d039f538d7153714f4c8dc027d9a5`. No Rust or TLS code changed.

## Policy

`scripts/pq_ssh.py` now pins `Ciphers` for every Python SSH/rsync caller,
including the EC2 Mac's RSA stopgap and its hop to Linux. The standalone
`scripts/baselines/macbox-ec2.sh` uses the same list. The Linux sshd config
from `scripts/openssh-pq.sh` pins it too:

- `chacha20-poly1305@openssh.com`
- `aes256-gcm@openssh.com`

AES-128, AES-192 and all CTR modes are excluded. Linux still requires
`mlkem768x25519-sha256` KEX and `ssh-mldsa44-ed25519` host and user signatures.

The shared EC2 Mac (`i-0b945cc399a94c5be`, left running) now enforces the
same ciphers and ML-KEM KEX in the persistent early include
`/etc/ssh/sshd_config.d/000-sable-pq.conf`. Its checked-in source is
[`scripts/lab/mac-sshd-pq.conf`](../../scripts/lab/mac-sshd-pq.conf),
SHA-256 `34289d93682b6bdeb0c71f176af38b4d5a3b4124756415a88c5206bfff9ffaaf`.
Apple's sshd remains OpenSSH 10.5, with the approved RSA stopgap:
`HostKeyAlgorithms`, `PubkeyAcceptedAlgorithms` and `CASignatureAlgorithms`
are all `rsa-sha2-512`; `RequiredRSASize` is 3072. The pinned host is RSA-3072;
the login key is RSA-4096. EC2 Instance Connect's existing
`AuthorizedKeysCommand` remains configured; global algorithm/size limits
apply to keys it supplies too.

A recovery master connection stayed open while installing and checking the
include with Apple's `sshd -t` / `sshd -T`. Independent new connections
succeeded after policy deployment, authorization revocation and full key
retirement. The recovery connection was then closed. No sshd/launchd restart
or unrelated process restart was needed. The root config remains EC2 Init-managed.

## EC2 proof

Fresh, uniquely named Ubuntu 24.04 hosts in us-east-2a, with OpenSSH 10.6p2
built by the normal lab user-data path:

| Target | Instance | Type | Result |
|---|---|---|---|
| `x86-clean-pqcipher6b86` | `i-06d8e0bfff5861aec` | c7i.large | 13/13 |
| `graviton-clean-pqcipher6b86` | `i-0215d436be2e8f7e1` | c8g.large | 13/13 |
| shared EC2 Mac | `i-0b945cc399a94c5be` | mac-m4.metal | 15/15 plus weak-host rejection |

On **each** Linux host and the Mac, remote loopback probes:

- Authenticated with each allowed cipher separately; debug logs show the
  cipher in **both directions**, ML-KEM KEX and the expected host/user signatures.
- Rejected AES-128-GCM, AES-128-CTR, AES-192-CTR and AES-256-CTR-only clients.
- The real pinned client helper rejected temporary loopback sshds offering
  each of those ciphers alone (Thread port 21941), with `no matching cipher found`.
- Rejected curve25519-only KEX, Ed25519-only host signatures and old
  Ed25519 user keys. The Mac's old key was still authorized for that probe.

The Mac also rejected a temporarily authorized RSA-2048 user key and
RSA-SHA2-256 login signature. A temporary RSA-2048 host on port 21942 was
rejected by the pinned client with `Bad server host key: Invalid key length`.
Temporary authorization, listeners and private-key fixtures were removed.

The actual `mac.to_linux` transfer path copied a small text file to the fresh
x86 host. Its follow-up connection logged ML-KEM, ML-DSA host/user signatures
and ChaCha20-Poly1305 in both directions. The final independent external Mac
reconnect logged ML-KEM, RSA-SHA2-512 host/user signatures and ChaCha20.

Commands/procedure:

```sh
python3 scripts/lab/lab.py up x86 --clean --name pqcipher6b86 --type c7i.large --hours 1
python3 scripts/lab/lab.py up graviton --clean --name pqcipher6b86 --type c8g.large --hours 1
# lab.sync(target, ref=515fffb...) archived and atomically synced the exact commit.
# Verification wrapper bypassed only lab.sync's cargo-build remote command.
python3 scripts/lab/lab.py ssh x86 --clean --name pqcipher6b86 'set -e; uname -m; cat /lab/src/.lab-sha; cd /lab/src; python3 -m py_compile scripts/pq_ssh.py scripts/lab/lab.py scripts/lab/mac.py; sh -n scripts/openssh-pq.sh; bash -n scripts/baselines/macbox-ec2.sh; cd /tmp/pqcipher6b86; python3 verify.py'
# The identical command ran on graviton with the same --clean / --name options.
python3 scripts/lab/lab.py down x86 --clean --name pqcipher6b86
python3 scripts/lab/lab.py down graviton --clean --name pqcipher6b86
```

Remote checks were `python3 -m py_compile` on `pq_ssh.py`, `lab.py`, `mac.py`;
`sh -n scripts/openssh-pq.sh`; `bash -n scripts/baselines/macbox-ec2.sh`;
and [`verify-ssh.py`](2026-12-03-ssh-ciphers/verify-ssh.py) on each fresh host.
The [orchestration wrapper](2026-12-03-ssh-ciphers/sync-check.py) records the
exact sync bypass and remote command. The shared Mac ran the same SSH probe
harness with its RSA credentials.
No local compilation/product execution or unrelated cargo/image/browser gate
was rerun. The previously reviewed combined Rust/TLS gate remains the evidence
for unchanged code. The standalone MacBox launcher was syntax-checked only;
no MacBox/fleet/smoke host or GitHub Actions run was started for this change.

## Retirement and cleanup

Rechecked local process inventory, Mac `who` and transfer/script processes:
no other lab/fleet/smoke/nightly/transfer job was active. Across us-east-1,
us-east-2 and us-west-2, queried **all** nonterminal instances using either old
EC2 key-pair name, including instances outside `Owner=fin:lab`. Only the shared
Mac retained old `KeyName` metadata; its new RSA key independently connected.

After the reconnect, removed exactly the Mac authorized-key line fingerprint
`SHA256:Hu5lfXqFY2Unhq5KmkyW6chv+wsfvibSHp+VZXAEOjI`, preserving the RSA line
and any unrelated entries. Removed only these local files after matching both
public and derived-private fingerprints:

- `~/.keld-lab/keys-linux/ssh-key` and `.pub`:
  `SHA256:qk2I7yehIdXgTJzPhPQZV5h3YOxUNMHN0Jrrkfoue7Y`.
- `~/.keld-lab/keys-mac/ssh-key` and `.pub`:
  `SHA256:Hu5lfXqFY2Unhq5KmkyW6chv+wsfvibSHp+VZXAEOjI`.

Deleted exactly EC2 pairs `keld-lab-linux` (`key-0c0e8f996b7f7496a`) and
`keld-lab-mac` (`key-0d47f38a84eac2e35`) in us-east-2 after checking their
fingerprints. Neither name existed in us-east-1 or us-west-2. New Linux ML-DSA
and Mac RSA keys/pair remain. The Mac's original `KeyName` metadata persists;
it does not restore the revoked authorization.

A fingerprint scan of small individual key files throughout the Mac user's
home found no old private-key copies, only the authorization line removed
above. An initial unprivileged scan could not read one Control Center plist;
a final privileged scan checked 158,014 small files in the same home after
fixture cleanup, with zero matches and zero read errors. No old private-key
copy in that home needed separate deletion. Temporary test copies under
`/tmp/pqcipher6b86` were removed.

Fresh host IDs, root/data-volume IDs, exact synced SHAs, cases and sanitized
SSH negotiation logs are retained in [the evidence directory](2026-12-03-ssh-ciphers/).
Teardown receipts and a final EC2 describe check confirm both new instances
are `terminated` and all four root/data volumes are absent. Cached source volumes/snapshots and the shared Mac were left alone.
