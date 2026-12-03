# Deploying Sable

The [Dockerfile](../Dockerfile) builds a small image (Debian slim with two
binaries, Sable's own UI-profile providers, the FirstFrame example and a
pinned Caddy as the TLS front) for linux/arm64 and linux/amd64. It contains no
Apple files.

```sh
docker buildx build --platform linux/arm64,linux/amd64 -t sable .
docker run -d --name sable -p 7480:7480 -v sable-data:/data \
  -e SABLE_TLS_NAMES=sable.example.com,203.0.113.5 sable
docker logs sable                     # the certificate fingerprints to pin
docker exec sable sable demo          # the CLI inside reads /data/token
docker exec sable cat /data/token     # for clients outside the container
```

## What it needs from the host

- **No privileges.** It runs as uid 10001, works with `--cap-drop ALL` and
  `--security-opt no-new-privileges`, and needs no devices, KVM or GPU. Every
  engine process confines itself without privileges: seccomp, Landlock and
  mseal ([security.md](security.md)). The container runtime's default seccomp
  profile has to allow `seccomp(2)` and `landlock_*`, as Docker's and
  containerd's defaults do. Two layers need the host's help: a private
  network namespace needs unprivileged user namespaces (Docker's default
  profile and Ubuntu 24.04's AppArmor refuse them; without one, set
  `SABLE_NETWORK=off` unless apps need the network), and resource limits need
  a delegated cgroup named by `SABLE_CGROUP`. The launch log says which
  layers applied.
- **CPU architecture decides the engine.** Native on arm64, jit on x86_64. The
  real iOS runtime backend needs arm64.
- **`/dev/shm`** for the frame rings: 4 slots of 1.3 MB per running app.
  Docker's default 64 MB holds about 12 apps. Raise it with `--shm-size` for
  more.
- **State** lives in `SABLE_HOME` (`/data` in the image): devices, installed
  apps, logs, imported runtimes.
- **Network.** One TCP port (7480): the TLS front. sabled itself listens on
  `127.0.0.1:7481` inside the container, with a bearer token the default
  command generates into `/data/token`; set `SABLE_TOKEN` (16+ characters) to
  choose your own. Clients on another host must upload apps, because path
  installs are loopback-only. See [Remote access](#remote-access) and
  [security.md](security.md).
- **The apps' network.** sabled gives every phone `SABLE_PHONE_NETWORK`
  (default `on`): the internet, with Sable's Darwin socket layer refusing
  link-local and cloud metadata addresses (169.254.0.0/16, fe80::/10),
  private ranges (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7),
  loopback, 0/8 and multicast. The host's name servers stay reachable on
  port 53. `open` allows everything, `loopback` gives each app only its own
  loopback (where user namespaces are allowed), `off` no IP sockets. The
  `on` filter is Sable's own check in the emulated socket calls: it stops
  honest apps and request-forgery bugs in them, not native code that makes
  the Linux call itself (neither seccomp nor Landlock sees addresses). On a
  shared host, back it with a firewall rule for the user sabled runs as,
  which is a real boundary:

  ```
  iptables  -A OUTPUT -m owner --uid-owner sable -d 169.254.169.254 -j REJECT
  ip6tables -A OUTPUT -m owner --uid-owner sable -d fd00:ec2::254 -j REJECT
  ```

  (and the private ranges your network needs closed), or use
  `SABLE_PHONE_NETWORK=loopback`. HTTPS certificate checks run in the
  runtime's own trustd, which sabled starts once per runtime
  ([daemons.md](daemons.md)).

## Remote access

sabled speaks plain HTTP. It refuses to listen anywhere but loopback unless
given `--insecure-plain-http`, because the bearer token and everything else
would cross the network readable. Remote clients come in one of two ways.

### The TLS front (the image's default)

`sable-start`, the image's command, runs sabled on `127.0.0.1:7481` and
[Caddy](https://caddyserver.com) on `:7480`. Caddy is 2.11.9, its release
binary pinned by SHA-512 in the Dockerfile, configured by
[docker/Caddyfile](../docker/Caddyfile):

- **TLS 1.3 only.** TLS 1.2 clients get a `protocol_version` alert. Plain
  HTTP to 7480 gets `400 Client sent an HTTP request to an HTTPS server`.
- **Post-quantum key exchange only.** The one group offered is the hybrid
  X25519MLKEM768. A client that offers only classical groups (X25519, P-256,
  P-384) gets a `handshake_failure` alert. Clients need a TLS stack with
  X25519MLKEM768: OpenSSL 3.5 or later (curl, Python), Go 1.24 or later, or
  current Chrome, Firefox and Safari. OpenSSL 3.0 (Debian 12, Ubuntu 24.04)
  and LibreSSL (macOS's curl) can't connect. Use the SSH tunnel below for
  those, or a container with OpenSSL 3.5 (Debian 13). SecP256r1MLKEM768 and
  SecP384r1MLKEM1024 aren't offered because Caddy 2.11 has no names for them.
- **No 256-bit curves in the certificates.** With nothing mounted, the first
  start makes a P-384 certificate authority and a P-384 server certificate
  (ECDSA with SHA-384) in `/data/tls`. The server certificate is valid for
  `SABLE_TLS_NAMES`, a comma-separated list of DNS names and IP addresses
  (default `localhost`, `127.0.0.1`, `::1` and the container's hostname). It
  is remade when the names change or within 30 days of expiry; the CA
  stays. There are no ML-DSA certificates: browsers can't verify them, and
  Caddy can't choose one per client over an ECDSA certificate.
- **Fingerprints.** The start prints the CA's SHA-256 fingerprint and the
  server key's pin, and writes them to `/data/tls-fingerprints.txt`:

  ```
  sable-start: CA (trust this, or pin a fingerprint below): /data/tls/ca.pem
  sable-start: CA SHA-256 fingerprint:     79:52:1E:...:3E:EA
  sable-start: server certificate SHA-256: 05:C0:5E:...:49:C1
  sable-start: server key pin (curl --pinnedpubkey): sha256//AUcjLBK...dBy8k=
  ```

  Clients either trust the CA (`docker exec sable cat /data/tls/ca.pem`,
  checked against the fingerprint in the log) or pin the server key.
- **Your own certificate.** Mount a directory holding `cert.pem` (the chain,
  server first) and `key.pem` at `/etc/sable/tls`. The start refuses a chain
  holding a P-256, Ed25519 or RSA key under 3072 bits.
  `SABLE_TLS_ALLOW_WEAK_CERT=1` serves it anyway, with a warning at every
  start. Let's Encrypt issues P-384 when asked
  (`certbot --key-type ecdsa --elliptic-curve secp384r1`).
- **Streams pass through unbuffered** (`flush_interval -1`): WebSocket
  upgrades, MJPEG and followed logs. On EC2, tap-to-frame through the front
  was 0.16 ms (Graviton c8g) and 0.55 ms (x86 c7i) slower at the median than
  direct loopback.
- **No token in the logs.** Caddy keeps no access log and redacts
  `Authorization` and `Cookie` in its error log. sabled logs method, path and
  status. The token is never accepted in a URL.

Clients:

```sh
TOKEN=$(docker exec sable cat /data/token)        # on the Docker host
docker exec sable cat /data/tls/ca.pem > sable-ca.pem

# MCP clients and agents: POST https://HOST:7480/mcp with the same header
curl --cacert sable-ca.pem -H "Authorization: Bearer $TOKEN" https://sable.example.com:7480/v1/devices
# By address, pinning the key instead of checking the name:
curl -k --pinnedpubkey 'sha256//AUcjLBK...dBy8k=' -H "Authorization: Bearer $TOKEN" https://203.0.113.5:7480/v1/devices
# Node-based clients: NODE_EXTRA_CA_CERTS=sable-ca.pem. Python: SSL_CERT_FILE=sable-ca.pem.
```

The browser viewer and dashboard: open `https://HOST:7480/#token=TOKEN` (or
`/dashboard#token=TOKEN`). The part after `#` never leaves the browser. The
page trades it once for an `HttpOnly; Secure; SameSite=Strict` cookie and
removes it from the address bar. Without the cookie the page asks for the
token. Trust `sable-ca.pem` in the browser, or use a certificate of your own.

### The SSH tunnel (the CLI)

The `sable` CLI speaks plain HTTP and has no TLS client, so
`SABLE_ADDR=https://...` fails with a hint. Reach a remote daemon through SSH:

```sh
# sabled installed on the host (install.sh), listening on 127.0.0.1:7480:
ssh -N -L 7480:127.0.0.1:7480 sable-host
SABLE_ADDR=127.0.0.1:7480 SABLE_TOKEN=... sable device ls
```

In the container, sabled listens on the container's own loopback, which SSH
on the host can't reach. Either run the container with `--network host`, so
sabled is on the host's `127.0.0.1:7481`, and tunnel with
`ssh -N -L 7480:127.0.0.1:7481 sable-host`; or run the CLI inside the
container: `ssh sable-host docker exec sable sable device ls`.

Make the tunnel post-quantum too. Use OpenSSH 10.6 or later on both ends,
authenticate with an `ssh-mldsa44-ed25519` key, and allow only the ML-KEM
key exchange:

```
# ~/.ssh/config
Host sable-host
    KexAlgorithms mlkem768x25519-sha256
    IdentityFile ~/.ssh/id_mldsa44_ed25519
```

`ssh -G sable-host | grep kexalgorithms` shows what will be offered, and
`ssh -v` logs the negotiated `kex: algorithm:`.

### Plain HTTP, on purpose

On a network you trust (a private link between two containers, or a platform
that terminates TLS itself), override the command:
`sabled --listen 0.0.0.0:7480 --token generate --insecure-plain-http`. The
daemon warns at every start. Anyone who can read that network can read the
token.

## Apple's runtime: mount or import at first start, never bake

Sable cannot ship Apple's iOS Simulator runtime, and you must not put one in an
image you distribute. You can make it available in two ways:

```sh
# Mount read-only, register by reference (nothing is copied):
docker run -d -v "/path/to/iOS 27.2.simruntime/Contents/Resources/RuntimeRoot":/sim/root:ro \
  -e SABLE_TOKEN=... sable
docker exec <ctr> sable runtime import /sim/root --reference --accept-apple-license

# Or copy into the /data volume once (iOS 27.2: 16.6 GB in 227 s on this Mac's
# arm64 Docker; a few root-only private/var databases are skipped and recorded):
docker exec <ctr> sable runtime import /mnt/iOS.simruntime --accept-apple-license

# Or from an Xcode .xip that bundles a runtime. Sable reads xar, pbzx and cpio
# itself and needs only xz (in the image). Only RuntimeRoot is written: a 7.6 GB
# archive took 95 s.
docker exec <ctr> sable runtime import /mnt/Xcode.xip --accept-apple-license
```

The runtime is the only Apple software the host needs. The three libraries a
simulator process loads from macOS (`libsystem_kernel`, `libsystem_platform`,
`libsystem_pthread`) are Sable's own, built into the `sable` binary
([libsystem.md](libsystem.md)); `--host-libs DIR` uses other copies instead,
for comparisons. Copy mode skips the runtime's built-in apps
(`Applications/`, about 1 GB) unless you pass `--with-apps`.

## Sandbox platforms

Sable is one unprivileged process tree per host. It needs no nested
virtualisation, which makes it a good fit for sandbox platforms. What follows
is how each platform maps on. None of these platforms has been run end to end
yet.

- **Firecracker microVMs.** Boot a minimal Linux guest and run `sabled` (or the
  container) in it. A VM can hold several devices. The repository's density
  work ([sandbox-design.md](sandbox-design.md),
  [evidence/density](../evidence/density/RESULTS.md)) used 150 concurrent CPU
  microVMs. Pass the runtime in as a read-only virtio block device and use
  `--reference`.
- **E2B.** Build a custom template from this Dockerfile and start `sabled` in
  the template's start command. Agents inside the sandbox use `sable mcp` or
  the daemon's loopback address. Expose 7480 (the TLS front) for agents
  outside it.
- **Modal.** Use the image as a Modal image with `sabled` in a `@modal.web_server`
  on port 7480. Modal terminates TLS itself and connects over plain HTTP, so
  that command needs `--token generate --insecure-plain-http`; clients then
  get Modal's TLS, not the post-quantum-only front. Put the runtime in a
  Modal Volume and import it with `--reference`.
- **Fly Machines.** Deploy the image with `internal_port = 7480` as a plain TCP
  service (no `tls` or `http` handler), so clients reach the front's TLS, and
  set `SABLE_TOKEN` as a secret. Use arm64 machines for the native engine.
- **Kubernetes.** A Deployment, or a StatefulSet with a PVC at `/data`, using
  `securityContext: {runAsNonRoot: true, runAsUser: 10001,
  allowPrivilegeEscalation: false, capabilities: {drop: [ALL]}}`. Back
  `/dev/shm` with an `emptyDir: {medium: Memory}` sized for the app count.
  Health check: an exec probe running `sable daemon status`, or an HTTPS
  `GET /v1/health` from a prober whose TLS has X25519MLKEM768. Mount the runtime from a read-only volume and
  register it from an init container or a postStart hook.

## Many devices on one host

One daemon manages any number of devices, each with its own engine process,
FIFOs and ring. Create them with `sable device create NAME` or `start_phone`.
The engine's fleet measurements ([native-arm.md](native-arm.md),
`scripts/fleet`) apply, because the daemon reads the same ring the fleet
driver reads.
