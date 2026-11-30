# The bar

Sable runs real, unmodified iOS apps on any Linux server, and it has to be clearly better than Apple's Simulator on a Mac: about 10x, not just at parity. Every target below is measured on real hardware (EC2 x86_64 and Graviton, or this Mac for Simulator comparisons). Numbers from Rosetta or emulation don't count. A change that makes a number worse needs a written reason in its commit.

Baseline, measured on the same app and workload (`scripts/baselines`): an M3 Max with 36 GB stays smooth at 8 Simulator phones and stops booting at 14, with each phone adding about 0.8 GB. iphone-sandbox gets 6–8 phones on a 24 GB M2.

## Performance and efficiency (real apps: UIKit template, SwiftUI template, the corpus)

| What | Target |
|---|---|
| Cold start to first frame, real app | < 1 s (Simulator: tens of seconds to boot) |
| Warm launch (runtime already mapped) | < 300 ms |
| Frame rate per instance under continuous input | ≥ 60 fps |
| Tap → changed frame, p99, at full density | < 16 ms |
| Private memory per real app instance (frameworks shared) | < 100 MB |
| Density vs Simulator, per GB of RAM | ≥ 10x |
| Density vs Simulator, per $ | ≥ 10x |
| x86_64 translated speed | ≥ 2x qemu-user, within 3–5x of native arm64 |

On a dedicated 64-core c8g.16xlarge, the animated SandboxDemo workload exceeded the tap-response target at one phone. The p99 for the first frame visibly acknowledging that tap was 28.4 ms in both one-phone runs. At 192 phones, visible-response p99 was 127.1 ms and next-frame p99 was 42.0 ms. One of 11,520 attempts had an unread frame and counted as missing. [Density sweep, input workload and individual tap evidence](../evidence/lab/2026-11-30-visible-tap-density.md)

## Correctness

- Every real app in the corpus renders the same as on the real Simulator. Measure the per-pixel difference after colour and scale normalisation, report it, and keep it small and explained.
- Input behaves like the Simulator: tap, swipe, type, buttons, rotation where supported.
- Anything unsupported fails clearly, naming what it is. Never fake success.

## Developer experience

- Install takes one command, and `sable run MyApp.app` works within 5 minutes of a clean machine, including the runtime import.
- `sable build` handles SwiftPM, .xcodeproj and .xcworkspace projects on Linux with no Mac, producing a .app that also runs on Apple's Simulator.
- Errors say what failed, why, and what to do next.

## Agent experience

- One MCP call goes from a project path to a running app with a screenshot (`build_and_run`).
- A fresh agent with only AGENTS.md and llms.txt can build, run, drive and debug a sample app with no human help. We test that regularly and fix every point of friction it hits.
- Screenshots and coordinates are in points, actions can return a fresh screenshot, and logs are one call away.

## Ownership

Open source (MIT). We ship no Apple files: users import a runtime and SDK from their own Xcode.
