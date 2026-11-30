# Headline: real iOS phones per server, Sable vs the Simulator (2026-11-30)

Measured against [docs/bar.md](../../docs/bar.md) ("Density vs Simulator, per GB of RAM ≥ 10x; per $ ≥ 10x").
Every number below comes from the lab's quiet AWS machines. Raw data: [2026-11-30-headline-c8g.16xlarge.json](2026-11-30-headline-c8g.16xlarge.json)
(Sable) and [2026-11-30-mac-mac-m4.metal.md](2026-11-30-mac-mac-m4.metal.md) (Simulator).

## Result

| | Sable on Linux | Apple Simulator (lab) | Apple Simulator (iphone-sandbox, published) |
|---|---|---|---|
| Machine | c8g.16xlarge: Graviton4, 64 vCPU, 128 GiB | mac-m4.metal: M4, 10 cores, 24 GB | mac2-m2.metal: M2, 8 cores, 24 GB |
| On-demand price | $2.552/h | $1.23/h (dedicated host, 24 h minimum) | $0.878/h (dedicated host, 24 h minimum) |
| Phones at 60 fps | **96** (median 58.9 fps, slowest 58.1) | not measured at 60 fps | – |
| Phones at 30 fps | **≥ 256** (median 33.9 fps, slowest 28.3; the highest N tried) | **10** (12 did not boot and measure within 30 min) | 6–8 |
| Launch, spawn to first frame, all phones together | 0.78 s median at N=96, 1.46 s at N=256 | phone boot 148 s each at N=10 (18 s alone) | – |
| Tap → frame, p50 / p99 | 7.4 / 73 ms at N=96; 17 / 469 ms at N=256 | 3.3 / 10.5 ms (p95 max) at N=10 | – |
| Private memory per phone (USS) | 41 MB | – | – |
| Host memory per phone (MemAvailable drop ÷ N) | 51 MB at N=96; 48 MB at N=256 | 1.7 GB (16.9 GB added at N=10) | about 0.8 GB per phone (M3 Max baseline in docs/bar.md) |
| CPU per phone | 0.38 vCPU at N=96; 0.25 at N=256 | 0.59 core at N=10 | – |

### The two ratios docs/bar.md asks for

Like for like: the Simulator's 30 fps ceiling against Sable's 30 fps result. Sable's ≥ 256 is a lower bound, because it was the highest N tried.

| Ratio | Sable | Simulator (lab M4) | Simulator (iphone-sandbox M2) | Sable ÷ Simulator | Bar |
|---|---|---|---|---|---|
| **Phones per $-hour** (phones ÷ on-demand $/h) | 256 ÷ 2.552 = **100.3** | 10 ÷ 1.23 = **8.1** | 6–8 ÷ 0.878 = **6.8–9.1** | **12.4x** (M4), **11–15x** (M2) | ≥ 10x: **met** |
| **Phones per GB of host RAM** (phones ÷ installed RAM) | 256 ÷ 128 = **2.0** | 10 ÷ 24 = **0.42** | 6–8 ÷ 24 = **0.25–0.33** | **4.8x** (M4), **6–8x** (M2) | ≥ 10x: **not met on installed RAM** |
| Phones per GB actually used (phones ÷ host memory added) | 256 ÷ 12.4 GB = **20.7** | 10 ÷ 16.9 GB = **0.59** | – | **35x** | |

At 60 fps, Sable gives 96 ÷ 2.552 = **37.6 phones per $-hour**, 4.6x the Simulator's 30 fps figure (8.1). At 30 fps on the same box it reaches 100.3.

**Why per GB of installed RAM misses while per GB used is 35x.** At N=256 Sable used 12.4 GB of the box's 128 GiB, so this run was CPU-bound, not memory-bound. The c8g family gives 2 GiB per vCPU. The same per-phone cost on a CPU-heavier box gets more phones per installed GB, and the per-GB ratio follows the instance shape. At 48 MB per phone, 128 GiB would hold about 2,600 phones before memory runs out. Phones per installed GB is the bar's wording, so it is reported as not met here, with the reason.

## Method

- **Sable.**
  - Main e66691b (fork server, direct traps, Sable's own libsystem) on a fresh c8g.16xlarge in us-east-2a with a clean volume: it never held a macOS file, and there are no macOS host libraries.
  - iOS 27.2 runtime (24B8117), iPhone 18 Pro device type, 3x (1206×2622).
  - Every phone is a separate SandboxDemo (SwiftUI, unmodified Simulator build) launched with `sable sim --zygote`, as sabled launches by default.
  - Each runs `SABLE_AGENT_TEST_ANIMATION=small`, a compositor animation that redraws every display frame, and is tapped twice a second.
  - N = 32, 64, 96, 128, 160, 192, 224, 256. Each step launches all copies, waits for the first frames, settles 3 s, then drives for 10 s.
  - fps is presented frames per second per phone. A step "holds" a rate when at least 90% of copies are up and the median copy reaches 98% of it (58.8 or 29.4 fps).
  - Memory comes from `smaps_rollup` of each app process (the forked child) and from the host's MemAvailable before and during. CPU is from `/proc/PID/stat`.
  - Driver: `scripts/lab/bar_remote.py --density-only --zygote`.
  - Every copy launched at every N; nothing crashed.
- **Simulator.**
  - `scripts/baselines/sim_baseline.py` on the lab's EC2 Mac (mac-m4.metal, Xcode 27.2, iOS 27.2), with Sable's VM stopped and the host quiet.
  - N fresh iPhone 17 Pro Simulators, booted headless; FirstFrame tapped at 120 taps/s (throughput) and 8/s (latency) through simbench. The target is 30 colour changes/s per phone.
  - Each N ran under a hard 30-minute limit. N=10 held the target; N=12 did not finish booting and measuring within the limit.
- **iphone-sandbox:** the published 6–8 phones on a 24 GB M2, quoted from docs/bar.md, priced at mac2-m2.metal on-demand.

## Caveats

- **The apps differ.** Sable ran SandboxDemo (SwiftUI) with a full-rate animation. The Simulator sweep ran FirstFrame (a small UIKit app) under taps, the harness Fin baselines2 built. Both are real Simulator builds driven continuously. A SandboxDemo sweep on the Simulator is still to do.
- **Prices are on-demand list prices** in us-east-1/2. The Mac's 24-hour minimum makes short Simulator use cost more than shown.
- **Sable's 30 fps figure is a floor:** 256 was the highest N tried, and the run was CPU-bound with 115 GB free.
- **Tap latency tails:** p99 grows with N (73 ms at 96, 469 ms at 256), against the bar's p99 < 16 ms. That target is not met at density.
