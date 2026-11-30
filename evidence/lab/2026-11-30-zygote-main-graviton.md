# Launch and density through sabled on main: Graviton, 2026-11-30

Main at 91e155c (the fork server as sabled's default, security's sandbox,
Sable's own libsystem) plus sable-zygote's next commits, built at ac1083d:

- the runtime import indexes the shared cache's thread-register reads
  (b2a138f);
- sabled wakes at an app's exit instead of polling every 25 ms (4f6dee8);
- a new launch ends the app it replaces with SIGKILL (33d7b25);
- `launch-bench.py` records the prefetch list in an unmeasured launch first
  (ac1083d).

Two clean boxes, each Fin zygote's own and terminated after the runs:
`lab up graviton --clean --name zygote` (c8g.4xlarge, Graviton4, 16 vCPU,
32 GB) and `lab up graviton --clean --name zdense --type c8g.16xlarge`
(64 vCPU, 123.5 GB). Both run Ubuntu 24.04 in us-east-2a on an empty EBS
gp3 volume that never held a macOS file, filled by `lab apps --no-build`
with iOS runtime 24B8117, the device type plists, the agent and the apps.
Both use Sable's own libsystem with the sandbox on (Landlock, seccomp;
`SABLE_SANDBOX` unset). Nothing else ran on either box. "signal" is the
default trap entry; "direct" is `SABLE_TRAP=direct` (docs/sandboxing.md
7.6).

## A new SABLE_HOME's first launch

Before this change, the first `sable run` with a new daemon home took 8.52 s
(UIKitTemplate, [7bea54a](2026-11-30-zygote-sabled-graviton.md)). That
launch read the whole 1.6 GB cache text to find the instructions Sable
rewrites. `sable runtime import` now does that pass itself: `sable sim
--index-patches` reads the cache's executable mappings (from its header) in
64 MB pieces on all CPUs. It keeps one file of offsets per cache file in the
runtime's cache directory. The whole 2 GB cache holds one such instruction.

| | UIKitTemplate | SandboxDemo |
|---|---|---|
| first `sable run APP --device D` on a new home, fork server, signal | 0.406 s | 0.606 s |
| same, direct | 0.355 s | 0.579 s |
| the index, page cache dropped (runtime from EBS) | 3.2 s for both cache files (2.16 s + 1.08 s, 2.1 GB of text) | |
| the index, cache files in the page cache | 0.17–0.18 s | |

The import's time includes the index. Indexing produced the same sites as
the full scan it replaces, checked against the old per-range cache files.

## Launch to first frame (`scripts/launch-bench.py --drop-caches`, 7 runs, median (min–max))

"Cold" drops the page cache before each launch.

| | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| plain, cold, signal | 0.473 s (0.471–0.487) | 0.701 s (0.696–0.767) | < 1 s |
| plain, cold, direct | 0.458 s (0.448–0.613) | 0.670 s (0.666–0.810) | < 1 s |
| fork server with no template, cold, signal | 0.595 s (0.567–0.600) | 0.798 s (0.790–0.804) | < 1 s |
| fork server with no template, cold, direct | 0.621 s (0.604–0.627) | 0.800 s (0.787–0.804) | < 1 s |
| warm: forked from a parked template, signal | 0.091 s (0.090–0.092) | 0.261 s (0.260–0.263) | < 300 ms |
| warm: forked from a parked template, direct | 0.075 s (0.075–0.077) | 0.238 s (0.236–0.243) | < 300 ms |

A run without the recording launch measured 3.05 s and 4.10 s cold. Every
measured launch is killed at its first frame, before the prefetch list is
written, so a fresh cache directory never got one. sabled's apps keep
running and record it.

## Through sabled and MCP (`scripts/zygote-e2e.py`, 8 launches)

`launch_app` returns after the first frame with a screenshot. The time
includes that screenshot and stopping the app it replaces.

| `launch_app`, median of 7 after the first | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| fork server, signal | 0.098 s | 0.271 s | < 300 ms |
| fork server, direct | 0.086 s | 0.250 s | < 300 ms |
| `SABLE_ZYGOTE=0`, signal | 0.380 s | 0.605 s | |
| `SABLE_ZYGOTE=0`, direct | 0.359 s | 0.572 s | |
| before (7bea54a): fork server, signal | 0.151 s | 0.303 s | |

Where SandboxDemo's `launch_app` went, measured with temporary timing lines
(not committed):

| part | before | now |
|---|---|---|
| stop the replaced app | 8.5 ms (SIGTERM, then the guest's exit), plus up to 25 ms waiting for the exit poll | 0.25 ms (SIGKILL to the app and its proxy; waitid wakes at once) |
| spawn the proxy, fork, run to the first frame | 270 ms | 270 ms (signal), about 245 ms (direct) |
| screenshot (read the 3× frame, downscale, PNG) | 9–10 ms | 9–10 ms |

A warm SandboxDemo fork's timeline is: dyld's `main` at 19 ms, the run loop
at 60 ms, the scene at 105 ms and the first frame at 272 ms. The 167 ms from
scene to frame is SwiftUI and the first render. A profile of it
(`SABLE_PROFILE`, 342 samples) shows:

- `swift_conformsToProtocol` (22%). Shared-cache conformance lookups are
  in use: about 2,975 `_dyld_find_protocol_conformance` calls.
- AttributeGraph's layout descriptors.
- QuartzCore's CPU rasteriser. It runs `dispatch_apply` serially because
  Sable answers `QOS_MAX_PARALLELISM` with 1 on purpose (thread.rs: more
  workers grew libdispatch's heap about 390 KB/s while animating).

Phones launching SandboxDemo together over MCP, memory after 10 s:

| N | launched | launch median, fork / plain (signal) | same, direct | USS per app, fork / plain | PSS per app, fork / plain |
|---|---|---|---|---|---|
| 1 | 1 / 1 | 0.278 / 0.612 s | 0.254 / 0.597 s | 40.9 / 43.2 MB | 117.3 / 120.3 MB |
| 8 | 8 / 8 | 0.303 / 0.659 s | 0.278 / 0.635 s | 41.0 / 43.1 MB | 70.0 / 72.1 MB |
| 16 | 16 / 16 | 0.413 / 0.840 s | 0.390 / 0.804 s | 41.0 / 43.2 MB | 58.2 / 60.3 MB |

Each mode had one template per app, holding 0.9 MB of private dirty memory.

## Density through sabled at 60 fps (`scripts/lab/sabled_density.py`)

The workload is sizes_remote.py's. Every phone runs SandboxDemo with the
compositor test animation (small) and gets touch-down/up on its + button
twice a second. All launches go through one daemon, and so through one
SandboxDemo template, in batches of vCPUs/4. After 20 s to settle, presented
frames are counted over 30 s. A size "holds" N at 60 fps when 90% of phones
are up and the median phone presents at least 58.8 fps (98%), as
bar_remote.py counts it. Tap-to-frame latency was not measured this way:
the tap route waits for the screen to settle, which an animating app never
does.

| box | trap | N | up | fps median / p5 / min | host CPU | PSS / USS per app | launch all |
|---|---|---|---|---|---|---|---|
| c8g.4xlarge | signal | 32 | 32 | 59.5 / 59.4 / 59.4 | 62.5% | 49.3 / 38.7 MB | 2.3 s |
| c8g.4xlarge | signal | **40** | 40 | 59.2 / 59.0 / 58.9 | 77.9% | 47.2 / 38.7 MB | 3.4 s |
| c8g.4xlarge | signal | 48 | 48 | 58.5 / 58.2 / 58.2 | 90.7% | 45.7 / 38.6 MB | 3.3 s |
| c8g.4xlarge | signal | 64 | 64 | 53.2 / 52.7 / 52.5 | 99.3% | 44.0 / 38.7 MB | 4.9 s |
| c8g.4xlarge | direct | 44 | 44 | 59.1 / 58.9 / 58.9 | 79.4% | 46.4 / 38.6 MB | 2.8 s |
| c8g.4xlarge | direct | **48** | 48 | 58.9 / 58.8 / 58.7 | 85.6% | 45.7 / 38.6 MB | 3.1 s |
| c8g.4xlarge | direct | 52 | 52 | 58.4 / 58.1 / 58.0 | 92.0% | 45.2 / 38.6 MB | 3.3 s |
| c8g.4xlarge | signal, `SABLE_ZYGOTE=0` | 40 | 40 | 59.2 / 59.1 / 59.0 | 76.3% | 49.2 / 40.8 MB | 6.2 s |
| c8g.4xlarge | signal, `SABLE_ZYGOTE=0` | 48 | 48 | 58.6 / 58.4 / 58.3 | 89.9% | 47.7 / 40.7 MB | 7.5 s |
| c8g.16xlarge | signal | **128** | 128 | 58.8 / 58.7 / 58.6 | 85.1% | 42.4 / 39.8 MB | 2.7 s |
| c8g.16xlarge | signal | 144 | 144 | 57.3 / 57.0 / 56.7 | 93.5% | 42.1 / 39.8 MB | 3.1 s |
| c8g.16xlarge | signal | 160 | 160 | 55.1 / 54.6 / 54.4 | 95.9% | 41.9 / 39.8 MB | 3.4 s |
| c8g.16xlarge | direct | 120 | 120 | 59.4 / 59.3 / 59.3 | 73.8% | 42.5 / 39.8 MB | 2.5 s |
| c8g.16xlarge | direct | **128** | 128 | 59.1 / 59.0 / 58.9 | 81.3% | 42.4 / 39.8 MB | 2.9 s |
| c8g.16xlarge | direct | 136 | 136 | 58.5 / 58.3 / 58.2 | 86.8% | 42.2 / 39.8 MB | 2.8 s |
| c8g.16xlarge | direct | 152 | 152 | 56.8 / 56.5 / 56.2 | 92.6% | 42.0 / 39.8 MB | 3.8 s |

Most phones at 60 fps:

| | c8g.4xlarge (16 vCPU, $0.638/h) | c8g.16xlarge (64 vCPU, $2.552/h) |
|---|---|---|
| signal | 40 (2.5 per vCPU; 62.7 per $-hour) | 128 (2.0 per vCPU; 50.2 per $-hour) |
| direct | 48 (3.0 per vCPU; 75.2 per $-hour) | 128 (2.0 per vCPU; 50.2 per $-hour) |

Against the lab's size data ([sizes/README.md](sizes/README.md), ae4a67d,
`sable sim` launched directly, macOS host libraries, before the density
fixes): at 2.0 copies per vCPU the median copy ran at 58.5 fps on the
4xlarge, 47.5 on the 16xlarge and 32.5 on the 48xlarge, with 173–297 MB USS
per copy. Here, through sabled, 2.0 per vCPU is 59.5 fps on the 4xlarge
(N=32) and 58.8 on the 16xlarge (N=128), at 39–40 MB USS. Every copy came up.
Frame rates are even across copies: p5 is within 0.5 fps of the median at
every N, where the size data had 28.2 fps at p5 on the 4xlarge. The 48xlarge
was not rerun.

The big box still holds fewer phones per vCPU (2.0 against 2.5–3.0). At its
limit it is not CPU-bound: 81–87% busy, and at N=136 (direct) mpstat showed
57.5% user, 29.5% system, 12.9% idle. The daemon (47% of one CPU) and the
benchmark's driver (46%) were not the limit. The system share points at
kernel-side contention that grows with core count (scheduling, futexes, TLB
shootdowns); that is the next thing to look at. Until then, 4xlarge-class
hosts give more phones per dollar.

The fork server does not change density, which is CPU-bound. It launches 40
phones in 3.4 s instead of 6.2 s and saves about 2 MB of private memory per
app.

## Correctness

On the developer Mac (Docker, linux/arm64) at 9f172c1 plus these commits:

- `cargo fmt --all -- --check` and `cargo clippy --all-targets --locked -- -D warnings`;
- `cargo test -p sable --test patch_index` (the index finds every site across
  64 MB pieces, and only in a dyld cache's executable mappings).

- `cargo test -p sable --test dx` (9 passed) and `cargo test -p sabled` (20 passed);
- `scripts/real-runtime.sh` on 5e2fed3, exit 0: real_runtime (frames and
  taps against the real Simulator, and apps rendering and taking input
  through sabled with the fork server), sandbox 5/5 (including
  `real_workloads_make_no_refused_calls`), zygote 4/4 and real_input.
