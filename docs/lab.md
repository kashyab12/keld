# The test lab (AWS)

Every performance, density and correctness number comes from quiet, real
servers, not from a shared developer Mac. The lab is three kinds of machine
in `us-east-2`, driven by one script:

| Target | What | Type (default) | On demand |
|---|---|---|---|
| `graviton` | Linux arm64, Graviton4 (Neoverse V2), Sable natively | `c8g.4xlarge` (16 vCPU, 32 GB); `--type c8g.16xlarge` for density | $0.638/h ($2.552/h) |
| `x86` | Linux x86_64, Sapphire Rapids | `c7i.4xlarge` (16 vCPU, 32 GB); `--type c7i.16xlarge` | $0.714/h ($2.856/h) |
| `mac` | EC2 Mac dedicated host: Xcode, the real Simulator, and Sable in a Linux arm64 VM (Lima, Virtualization.framework) on the same hardware | `mac-m4.metal` (M4, 10 cores, 24 GB) | $1.23/h, **$29.52/day, 24 h minimum** |

```sh
L=scripts/lab/lab.py
python3 $L up graviton            # ~1-3 min; cached data volume attached at /lab
python3 $L sync graviton --ref main   # or a branch or SHA: pushes the tree, builds sable there
python3 $L bar graviton           # docs/bar.md suite -> evidence/lab/YYYY-MM-DD-graviton.md
python3 $L ssh graviton 'cmd'     # or no command for a shell
python3 $L video --cells 24       # grid video of concurrent apps in device frames
python3 $L apps --ref main        # rebuild agent + apps on the Mac host, retake Simulator
                                  # screenshots, copy them (and the runtime) to every box that is up
python3 $L bar mac                # Simulator vs Sable-in-VM, same hardware
python3 $L status                 # everything the lab owns, with prices
python3 $L down graviton          # terminate; the data volume stays for next time
python3 $L down all               # all Linux boxes; the Mac host stays (see below)

python3 $L up graviton --clean    # a box that never holds a macOS file (below);
python3 $L apps --target graviton-clean --no-build   # runtime, agent, apps, device-type plists
                                  # (--target graviton --clean --name N for a named box)
                                  # from the Mac host; --clean works with sync, ssh, bar, down
```

## What is on a box

A Linux box is Ubuntu 24.04 with a 40 GB root disk and the target's **data
volume** at `/lab` (gp3, 150 GB, 6000 IOPS, 500 MB/s, encrypted, kept between
runs):

```
/lab/apple/runtime/RuntimeRoot   iOS 27.2 (24B8117) Simulator runtime root   (BUILD, VERSION)
/lab/apple/devicetypes/*.simdevicetype   every iPhone and iPad device type, plists only
/lab/apple/hostlib/              (older volumes only) the Mac's libsystem dylibs
/lab/apple/agent/libSableAgent.dylib     built on the Mac host from the synced commit
/lab/apple/apps/*.app            UIKitTemplate, SandboxDemo (built on the Mac host)
/lab/apple/ref/*.png             the real Simulator's screenshots of those apps (iPhone 18 Pro)
/lab/src                         the synced tree (/lab/src/.lab-sha)
/lab/target/release/sable        its build;  /lab/rustup, /lab/cargo: Rust 1.93.1
/lab/cache                       SABLE_SIM_CACHE;  /lab/out: results
```

Run a real app by hand:

```sh
python3 scripts/lab/lab.py ssh graviton 'SABLE_SIM_CACHE=/lab/cache \
  /lab/target/release/sable sim --root /lab/apple/runtime/RuntimeRoot \
  --device-type "/lab/apple/devicetypes/iPhone 18 Pro.simdevicetype" \
  --agent /lab/apple/agent/libSableAgent.dylib --frames /tmp/f /lab/apple/apps/SandboxDemo.app/SandboxDemo'
```

Every remote command gets `RUSTUP_HOME`, `CARGO_HOME`, `CARGO_TARGET_DIR=/lab/target`
and `PATH` for the toolchain on the volume. `lab ssh` with no command opens a
plain shell (run `. <(echo "$ENV")` yourself, or use full paths).

On the Mac host: Xcode 27.2 at `/Applications/Xcode.app` (copied from the
controlling Mac), both iOS 27.2 runtimes (24B8117 and 24B91016s, from
`xcodebuild -downloadPlatform iOS`), Homebrew, Lima, the tree at `~/lab/src`
and builds at `~/lab/built`. `limactl shell sable` is the Linux VM (Ubuntu
24.04 arm64, 8 vCPUs, 16 GiB, 4K pages), laid out like a Linux box under `/lab`.

## For each Fin

- **zygote** (launch): `lab sync graviton --ref sable-zygote && lab bar graviton`.
  Cold launch drops the page cache, so the runtime is read from EBS (500 MB/s);
  warm launch has it cached. Both are spawn to first presented frame.
- **real-runtime** (fps, tap latency, rendering): the suite runs
  `SABLE_AGENT_TEST_ANIMATION=small|full` for frame rate, and taps for latency.
  Density runs every copy with the small animation. Push the agent change with
  `lab apps --ref BRANCH` (the agent is SDK-built on the Mac host), then
  `lab sync graviton --ref BRANCH`.
- **libsystem** (no macOS files): Sable ships its own libsystem_kernel/platform/pthread
  ([libsystem.md](libsystem.md)), so the lab copies no macOS file by default: no host
  libraries, and device types as plists only (their `Contents/MacOS` executable is a macOS
  CoreSimulator plug-in). `lab sync --apple --host-libs` still copies the Mac's dylibs for
  comparisons, and `bar_remote.py --host-libs DIR` uses them. Older data volumes keep their
  `/lab/apple/hostlib`, unused unless asked for. The `--clean` targets (`graviton-clean`,
  `x86-clean`) have their own volume, never made from a snapshot, that has never held a
  macOS file: the no-macOS gate runs there.
- **dx** (viewer, device frames): `scripts/lab/video_remote.py` draws device
  frames with your `sabled::frame` geometry (ported to Python until that
  lands). Swap it for `sabled::frame::compose` once merged.
- **build** (corpus): put corpus apps on the Mac host under `~/lab/built/apps/NAME.app`
  (or build them there), `lab apps` copies them, and
  `python3 /lab/bin/bar_remote.py --corpus NAME1,NAME2` (or `lab bar` after adding
  them to `--corpus`) measures launch, memory and pixels against the Simulator.
- **xjit** (x86_64): `lab up x86 && lab sync x86 --ref sable-xjit`. The real
  runtime is on the x86 volume too. `qemu-user` comparisons: `apt install
  qemu-user` on the box.
- **versions**: other runtimes go to `/lab/apple/runtime-BUILD/` the same way
  (`xcodebuild -downloadPlatform iOS -buildVersion ...` on the Mac host, then the
  copy in `scripts/lab/mac.py:to_linux`).

Two Fins can share a box. Only one `lab up`/`down` runs at a time per target
(a lock in `~/.keld-lab`). Benchmarks need the box to themselves: check
`lab ssh graviton uptime` first, and say in the report what else ran.

## Nightly runtime-version gate

`scripts/lab/nightly.py` runs the runtime version matrix
([support-matrix.md](support-matrix.md#runtime-versions)) without a person:

1. On the Mac host it syncs the ref, builds the agent and apps, and lists the
   installed iOS runtimes. It then looks in Apple's simulator index for any
   runtime newer than every installed one and tries `xcodebuild
   -downloadPlatform` for each (one retry when CoreSimulator is busy).
2. It brings up `graviton-versions-nightly` (c8g.large, two vCPUs and 4 GiB)
   and builds the ref there. The
   volume starts from the latest completed `data-arm64-versions` snapshot,
   or starts empty on the first run.
3. Each runtime gets an iPhone row and, where supported, an iPad row.
   The real Simulator runs each row on the Mac host. The oracle results
   and any missing runtimes or dyld caches go to the Graviton over the VPC.
   Sable runs the same row there (`scripts/matrix-sable.sh`). The iPad also
   gets two Sable-only window sizes with a frame and tap check for each. Then
   every runtime goes through sabled (`scripts/lab/versions_remote.sh`).
4. A night that added a runtime or cache snapshots the volume. The box
   terminates and its temporary volume goes with it.
   `scripts/matrix-report.py` writes `evidence/versions/nightly/<date>.md`,
   `<date>.json` and `latest.json` (numbers only) and lists regressions
   against the previous `latest.json`. Runtimes outside `loader::TESTED` get
   `qualify-report.py`'s verdict, with the newest tested runtime of the same
   night as its baseline.

```sh
python3 scripts/lab/nightly.py --ref main          # from any machine with the lab's AWS profile and ~/.keld-lab
python3 scripts/lab/nightly.py --only 24B8117 --keep --no-new   # one build, including its iPad row
```

Exit status: 0 no regressions, 1 regressions, 2 not run. `--issue` opens a
GitHub issue on regression (`gh`, the caller's token). `--ci` opens SSH from
the caller on the lab's Mac security group for the run and closes it after
(a CI runner's address changes every night). A full night with six runtimes
takes about an hour, mostly copying runtimes to the empty volume (100–300 s
each) and the Simulator's half (3–4 min per runtime).

`.github/workflows/versions-nightly.yml` runs it at 07:17 UTC. It does
nothing until two repository secrets exist:

- `LAB_AWS_ROLE`: an IAM role the workflow assumes through GitHub's OIDC
  provider (no long-lived key). It needs EC2 rights on resources tagged
  `Owner=fin:lab` (run, terminate, volumes, security-group ingress on the lab
  groups) and read access to describe calls.
- `LAB_STATE`: base64 of a `tar.gz` of `~/.keld-lab` (the Mac host's state and
  `known_hosts`, and the lab's SSH keys `keys-linux/mldsa-key` and
  `keys-mac/rsa-key`, with paths under `/home/runner/.keld-lab`; the per-box
  state is recreated). The workflow builds an OpenSSH 10.6 client first.

Evidence goes to the `versions-nightly` branch and to the run's artifacts. A
regression fails the run and opens an issue.

## SSH

Every connection is post-quantum (`scripts/pq_ssh.py`): the
`mlkem768x25519-sha256` key exchange and `ssh-mldsa44-ed25519` host and
login keys. A session that can't use them fails; nothing falls back to
curve25519, Ed25519 or ECDSA. That takes OpenSSH 10.6: on a Mac,
`brew install openssh` (the scripts find it unlinked under
`/opt/homebrew/opt/openssh`); elsewhere, `sh scripts/openssh-pq.sh client
PREFIX` and `PQ_SSH=PREFIX/bin/ssh`. Linux boxes build OpenSSH 10.6p2 at boot
(`scripts/openssh-pq.sh server`, tarball checked against its published
SHA-256), run it as their only sshd, and get their login key through
user-data. Both clients and servers allow only
`chacha20-poly1305@openssh.com` and `aes256-gcm@openssh.com`; AES-128,
AES-192 and CTR modes are excluded. This also applies to the Mac stopgap
and its Linux hop. Each box has its own `known_hosts`, started fresh at launch.

The one stopgap is the EC2 Mac host. Its sshd is Apple's OpenSSH 10.5, which
has ML-KEM but only the experimental `@openssh.com` ML-DSA name that 10.6
dropped, so the lab logs in with an RSA-4096 key and trusts only the host's
RSA-3072 key (`rsa-sha2-512`, `RequiredRSASize=3072`). The Mac host's own hop
to a Linux box uses Homebrew's OpenSSH 10.6 and pins that box's ML-DSA host key.
The shared Mac enforces the same policy on the server through
`/etc/ssh/sshd_config.d/000-sable-pq.conf` (source:
`scripts/lab/mac-sshd-pq.conf`). This early include survives EC2 macOS Init's
regeneration of the main config. Its signature and RSA-size limits also apply
to keys supplied by EC2 Instance Connect's `AuthorizedKeysCommand`.

The old Ed25519 `keys-{linux,mac}/ssh-key` files and EC2 key pairs
`keld-lab-linux` / `keld-lab-mac` have been retired. Use the ML-DSA Linux key
and RSA-4096 Mac key named above. The running Mac's EC2 `KeyName` metadata
still names its original pair; login authorization comes from its current
`authorized_keys` and sshd policy.

## Safety and cost

- Everything is tagged `Owner=fin:lab`, `KeldLab=<role>`. The lab never lists,
  changes or deletes anything without those tags. The account also runs
  production (an `iphone-sandbox` mac2 host); don't touch it.
- Linux boxes have a hard timer: `shutdown -h +MIN` at boot, shutdown
  behaviour `terminate` (default 3 h, `--hours` up to 8). `lab up` on a
  running box resets it. SSH is open only to the caller's /32, plus the Mac
  host's private address for in-VPC copies.
- Apple's runtime, SDK and SDK-built apps go only to these tagged boxes, on
  encrypted EBS. Never to S3, AMIs, other accounts, images or Git. They are
  copied straight from the Mac host to a box over the VPC (`tar | zstd | ssh`).
  `evidence/lab/` holds numbers only; videos go to the Thread's data folder.
- The Mac host is a dedicated host with a **24-hour minimum**. It stays
  allocated until the person or the Apex says to release it
  (`lab down mac --release-mac-host`). `lab status` prints its daily cost.
- Data volumes cost about $12/month each while kept (150 GB gp3 plus the
  extra IOPS and throughput). `lab snapshot graviton` keeps an encrypted
  snapshot for another AZ or a lost volume.

## Provisioning times (measured)

| Step | Time |
|---|---|
| `lab up graviton`/`x86`, empty volume (Rust installed onto it) | 178 s / 163 s |
| `lab up`, cached volume | see the latest report |
| iOS runtime root (18 GB) Mac host → box, in the VPC | 161–163 s |
| `xcodebuild -downloadPlatform iOS` on the Mac host (two 8.3 GB runtimes) | 6 min 20 s |
| Xcode.app 3.8 GB, laptop → Mac host | ~15 min (laptop uplink) |
| Lima VM create + boot on the Mac host | 72 s |
| `cargo build --release -p sable` on c8g.4xlarge, clean | 17 s |

Mac capacity on 2026-11-30 (`~/.keld-lab/mac/capacity-attempts.log`):
`mac2-m2pro.metal`, `mac2-m2.metal` and `mac2.metal` had no capacity in any
AZ of us-east-1, us-east-2 or us-west-2. `mac-m4.metal` had none in us-east-1
or us-west-2, and was allocated in us-east-2a. `mac-m4pro.metal` ($47/day),
`mac-m4max` and `mac-m3ultra` were not tried: they cost more than the accepted
$16–37/day.
