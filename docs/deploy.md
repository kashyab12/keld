# Deploying Sable

The [Dockerfile](../Dockerfile) builds a small image (Debian slim with two
binaries, Sable's own UI-profile providers, the FirstFrame example and a
nginx with OpenSSL 3.5 as the TLS front) for linux/arm64 and linux/amd64.
It contains no Apple files.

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
nginx on `:7480`. Both image stages use Debian 13 (trixie); nginx uses its
OpenSSL 3.5. [docker/sable-start](../docker/sable-start) writes the nginx
configuration at each start:

- **TLS 1.3 only.** TLS 1.2 clients get a `protocol_version` alert. Plain
  HTTP to 7480 gets `400 Client sent an HTTP request to an HTTPS server`.
  `ssl_conf_command Ciphersuites` permits only `TLS_AES_256_GCM_SHA384`
  and `TLS_CHACHA20_POLY1305_SHA256`. An AES-128-only client is refused.
- **Post-quantum key exchange only.** The hybrid groups are
  `X25519MLKEM768` and `SecP384r1MLKEM1024`. A client offering only
  classical groups (X25519, P-256, P-384) gets a `handshake_failure` alert.
  Clients need a TLS stack supporting one of those hybrids. OpenSSL 3.5
  clients (curl, Python) and Chromium can connect. OpenSSL 3.0 (Debian 12,
  Ubuntu 24.04) and LibreSSL (macOS's curl) can't; use the SSH tunnel below
  or a client container with OpenSSL 3.5 (Debian 13).
- **Two certificate chains.** With nothing mounted, the first start makes
  an ML-DSA-65 CA and leaf in `/data/tls/mldsa`, and a P-384 CA and leaf
  (ECDSA with SHA-384) in `/data/tls/p384`. OpenSSL chooses the chain for
  each handshake from the client's signature algorithms: ML-DSA-65 for
  OpenSSL 3.5 clients and Chromium 159 offering ML-DSA; P-384 for clients
  without ML-DSA (also tested in Chromium without ML-DSA support). The P-384 chain
  still depends on classical signatures; it provides browser compatibility.
  Server certificates cover `SABLE_TLS_NAMES`, a comma-separated list of
  DNS names and IP addresses (default `localhost`, `127.0.0.1`, `::1` and
  the container's hostname). They are remade when names change or within
  30 days of expiry; the CAs stay.
- **Fingerprints.** Startup prints each CA's SHA-256 fingerprint, each
  server certificate's fingerprint and each server key's pin, and writes
  them to `/data/tls-fingerprints.txt`. The CA bundle is
  `/data/tls/ca-bundle.pem`. Check both CA fingerprints against the log
  before trusting the bundle. A key pin must match the chain your client
  selects: ML-DSA-65 for an ML-DSA client, P-384 for a client without ML-DSA.
- **Your own certificates.** Mount a directory holding `cert.pem` (the
  chain, server first) and `key.pem` at `/etc/sable/tls`. To serve both
  algorithms, use P-384 for this pair and add `mldsa-cert.pem` and
  `mldsa-key.pem` for the ML-DSA chain. A single ML-DSA pair is also
  accepted, but clients without ML-DSA cannot use it. Startup checks both full chains
  and refuses P-256, Ed25519 or RSA keys under 3072 bits; ML-DSA is
  accepted. `SABLE_TLS_ALLOW_WEAK_CERT=1` overrides this with a warning
  at every start. A public CA's P-384 certificate can be paired with your
  own ML-DSA chain, whose CA clients must trust separately.
- **Streams pass through unbuffered.** `proxy_buffering off` and WebSocket
  upgrade headers preserve live frames, MJPEG and followed logs. Proxy
  read and send timeouts are 24 hours. Uploads also stream without buffering.
- **Request logging.** nginx disables access and per-request error logs,
  which can contain raw URLs or headers. Startup and process diagnostics
  still go to stderr. sabled logs method, path and status without headers
  or query strings. A `?token=` request is refused before proxying; browsers
  use `#token=` instead.

Clients:

```sh
TOKEN=$(docker exec sable cat /data/token)        # on the Docker host
docker exec sable cat /data/tls/ca-bundle.pem > sable-ca.pem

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
