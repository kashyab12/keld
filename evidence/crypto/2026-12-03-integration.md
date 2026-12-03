# Combined crypto integration gate, 2026-12-03

**Outcome: PASS.** Combined main `c1cf0a0caba3fe5ca865e58aca637b1b5304750d`
is ready to push under this gate. No product changes were needed. This branch
adds only this report; nothing was pushed or merged, and old lab keys were not retired.

## Hosts and exact source

All compilation, tests, Docker builds and product/browser execution ran on EC2
in `us-east-2a`. The Mac only orchestrated commands and inspected evidence.
Both fresh root hosts used uniquely named, encrypted clones of existing clean
lab data snapshots; they did not share a live data volume. No Apple import or
`--apple` sync was performed. The bundled profile/FirstFrame app was sufficient.

```sh
python3 scripts/lab/lab.py up x86 --clean --name pqintegration --hours 3
python3 scripts/lab/lab.py up graviton --clean --name pqintegration --hours 3
python3 scripts/lab/lab.py sync x86 --clean --name pqintegration --ref c1cf0a0
python3 scripts/lab/lab.py sync graviton --clean --name pqintegration --ref c1cf0a0
```

`lab sync` sent the committed tree and wrote the full expected SHA into
`/lab/src/.lab-sha`; the check/build logs record it. Commands used `lab ssh
--clean --name pqintegration TARGET ...`. Root Dockerfile builds used native
Docker, `--no-cache`, and no cross-architecture emulation.

| Host | Instance | Native image ID | Checks |
| --- | --- | --- | --- |
| x86, c7i.4xlarge | `i-0e986be99a993a642` | `5864e24abe137d8308a42ae072b420e0d74a0b25b23128f4740a2164fd70556f` (amd64) | all passed |
| Graviton, c8g.4xlarge | `i-023bc5ccf3c501d30` | `ec96343104ba481443b4639016cd3434a1b676c92b4e44db9078c578280682dc` (arm64) | all passed |

On **each** host:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --release -p sabled --lib       # 26 passed, 0 failed
cargo test --release -p sable --test dx    # 10 passed, 0 failed
sudo docker build --no-cache -t sable:pq .
```

## Observed transport and application behavior

- Provisioning, sync and SSH worked through the new lab tooling. SSH `-vvv`
  recorded `kex: algorithm: mlkem768x25519-sha256`, `kex: host key algorithm:
  ssh-mldsa44-ed25519`, and `sign_and_send_pubkey: signing using
  ssh-mldsa44-ed25519` on both architectures. Classical-only curve25519 KEX,
  Ed25519 host-key, and Ed25519 user-auth attempts all exited 255. Effective
  sshd policy also allowed only those ML-KEM/ML-DSA algorithms, with password
  and keyboard-interactive authentication disabled.
- TLS 1.3 negotiated `TLS_AES_256_GCM_SHA384` and
  `TLS_CHACHA20_POLY1305_SHA256`, `X25519MLKEM768` and
  `SecP384r1MLKEM1024`, and `mldsa65` signatures. Clients excluding ML-DSA
  selected `ecdsa_secp384r1_sha384`. AES-128-only, classical-only groups,
  SecP256r1MLKEM768-only and TLS 1.2 offers were refused with TLS alerts.
- CA and hostname verification passed **off-host in both directions** between
  the fresh hosts. Each direction checked four TLS combinations plus an
  authenticated `/v1/devices` request. Public CA bundles crossed authenticated
  lab SSH; clients used `-verify_return_error -verify_hostname localhost`, or
  curl `--cacert` with `--connect-to` over the peer's private IP. No insecure
  certificate bypass was used for these probes.
- Authenticated TLS MCP initialize/start/install/launch/tap/screenshot passed
  on each architecture. Missing/wrong/query tokens were refused; malformed
  query/header/cookie requests did not leak the token into container logs.
  MJPEG and WebSocket frames arrived through nginx. The final WebSocket probe
  received 60 changed frames per direct/TLS path on each host.
- Chromium **159.0.8154.6** selected ML-DSA (`0x0905`); Chromium
  **141.0.7390.37** selected P-384 (`0x0503`) on both hosts. Browser recordings
  cover sign-in, fragment removal, HttpOnly/Secure/SameSite=Strict cookie,
  dashboard/viewer frames, blue/green taps, sign-out and a fresh fragment login.
  Browser automation accepted the self-signed certificate; separate off-host
  probes above established verified trust. Screenshots were inspected locally.
- Mounted P-256, Ed25519, RSA-2048 and a weak secondary certificate were refused.
  RSA-3072, P-384, ML-DSA and dual certificate pairs started. The explicit weak
  override warned; non-loopback plain HTTP without its override was refused.
- The documented **`--network host` CLI tunnel path passed**: an x86 container
  used host loopback `127.0.0.1:7501`; the exact-revision Graviton CLI reached it
  through `ssh -L 127.0.0.1:22020:127.0.0.1:7501` and returned `[]` for devices.
  That peer SSH connection negotiated ML-KEM and ML-DSA host/user auth. Its
  temporary user key was generated on EC2, removed from authorized_keys, and
  deleted afterwards. Existing lab keys were neither copied nor retired.

## Probe corrections and limits

Retained sibling `pq-daemon-tls` probes were reviewed and reused. Initial logs
are retained alongside successful final runs. Ubuntu's Docker CLI rejected
`--progress=plain`; removing that presentation flag allowed the unchanged
Dockerfile to build. An initial 15-sample latency run left an alternating-tap
probe on the next probe's first colour, causing a no-new-frame timeout; the
complete final run used 20 samples per round and passed. The initial tunnel
worked but `-vv` lacked the signing debug line; `-vvv` supplied it on repeat.
These were observation/setup issues; repository scripts were not changed.

P-384 certificate compatibility still uses classical signatures by design.
This gate did not exercise Apple runtimes, Apple codesign validation, the
installer/LLVM build image, public CA issuance, or the shared Mac SSH stopgap;
those were outside this combined profile/TLS gate. It does not replace the
signing and SSH-infrastructure siblings' narrower proofs.

## Cleanup, cost and retained evidence

Both `lab down TARGET --clean --name pqintegration` commands succeeded at
approximately **08:36:25 UTC**. Independent AWS queries confirmed both instances
`terminated`, and an exact-ID volume filter returned `[]` for all four volumes:

- x86 root/data: `vol-0745f2036a5728051`, `vol-0ff8da86d3a425e83`.
- Graviton root/data: `vol-076f183423f7485ad`, `vol-0db00b84428860fd8`.

All six temporary ingress rules (two attempts, peer private `/32` only, ports
7480 and 22) were revoked and independently confirmed absent. Only the original
authorized key remained on each host before termination. Existing instances,
cached volumes, snapshots and lab keys were left alone. Estimated instance cost
was **$0.278** for about 12.36 minutes per host, using lab.py's hourly rates;
this excludes EBS, public IPv4 and transfer and is not an AWS billing total.

Evidence directory (retained with `.keep`):
`/Users/kashyab/.mako/thread-data/owned/04dd85d3-54f6-4b45-ac23-b46ef100998e/data/integration/`.
The [manifest](/Users/kashyab/.mako/thread-data/owned/04dd85d3-54f6-4b45-ac23-b46ef100998e/data/integration/manifest.json)
records file hashes. Main records are `checks-{x86,graviton}.log`,
`build-{x86,graviton}-retry.log`, `ssh-*-{success,classical-*}.log`,
`sshd-config-*.log`, `final-e2e-*.log`, `peer-proof-retry.log`,
`peer-rules-all-removed.json`, `teardown-*.log`, `teardown-confirmed.json`,
and `validation.log`. Reviewed probe sources are in `probes/`; each architecture
has `browser/`, `browser-p384/` (PNG/WebM) and `mcp-screenshot.png`.
Retained files were checked for the running containers' token bytes before
teardown; no token or private key was retained. Lesson: reset alternating-frame
probes between paths, and capture SSH signing with `-vvv`.
