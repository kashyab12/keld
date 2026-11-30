# Deploying Sable

The [Dockerfile](../Dockerfile) builds a small image (Debian slim with two
binaries, Sable's own UI-profile providers and the FirstFrame example) for
linux/arm64 and linux/amd64. It contains no Apple files.

```sh
docker buildx build --platform linux/arm64,linux/amd64 -t sable .
docker run -d --name sable -p 127.0.0.1:7480:7480 -v sable-data:/data sable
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
- **Network.** One TCP port (7480). Off loopback the daemon refuses to start
  without a bearer token. The image's default command generates one into
  `/data/token`; set `SABLE_TOKEN` (16+ characters) to choose your own.
  Clients on another host must upload apps, because path installs are
  loopback-only. See [security.md](security.md).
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
  `http://127.0.0.1:7480`. Expose 7480 with a token for agents outside it.
- **Modal.** Use the image as a Modal image with `sabled` in a `@modal.web_server`
  on port 7480. Put the runtime in a Modal Volume and import it with `--reference`.
- **Fly Machines.** Deploy the image with `internal_port = 7480` and set
  `SABLE_TOKEN` as a secret. Use arm64 machines for the native engine.
- **Kubernetes.** A Deployment, or a StatefulSet with a PVC at `/data`, using
  `securityContext: {runAsNonRoot: true, runAsUser: 10001,
  allowPrivilegeEscalation: false, capabilities: {drop: [ALL]}}`. Back
  `/dev/shm` with an `emptyDir: {medium: Memory}` sized for the app count.
  Health check: `GET /v1/health`. Mount the runtime from a read-only volume and
  register it from an init container or a postStart hook.

## Many devices on one host

One daemon manages any number of devices, each with its own engine process,
FIFOs and ring. Create them with `sable device create NAME` or `start_phone`.
The engine's fleet measurements ([native-arm.md](native-arm.md),
`scripts/fleet`) apply, because the daemon reads the same ring the fleet
driver reads.
