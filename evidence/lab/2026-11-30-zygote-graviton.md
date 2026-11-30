# Launch and density: fork server, Graviton, 2026-11-30

Fin zygote's own box: `lab up graviton --name zygote`, c8g.4xlarge (Graviton4,
16 vCPU, 32 GB, Ubuntu 24.04, kernel 7.0), us-east-2, data volume cloned from
lab snapshot snap-0b780b6fff4d98cd0 (EBS gp3, 6000 IOPS, 500 MB/s), terminated
after the runs. Load average 0.6–1.7 throughout; nothing else ran on the box.
iOS runtime 24B8117, device iPhone 18 Pro (1206×2622 @3×), agent built on the
lab Mac host from main at 03:31Z (compositor renderer).

Sable: branch sable-zygote at d85d592 (launch) and the same tree for density.
Before: main at c7f9b60, from lab's own report on the same instance type
([2026-11-30-graviton.md](2026-11-30-graviton.md)), where marked.

## Launch to first frame (`scripts/launch-bench.py`, 7 runs, median, min–max)

| | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| before (c7f9b60, lab report): cold, page cache dropped | 3.145 s | 4.292 s | < 1 s |
| before (c7f9b60, lab report): warm, runtime in the page cache | 0.427 s | 0.73 s | < 300 ms |
| plain, page cache dropped, before the prefetch (5c18c78) | 2.998 s (2.985–3.004) | 4.051 s (4.034–4.054) | |
| plain, page cache dropped (d85d592, prefetch) | 0.747 s (0.736–0.751) | 1.010 s (0.998–1.017) | < 1 s |
| through the fork server, no template, page cache dropped | 0.754 s (0.750–0.762) | 1.014 s (1.008–1.030) | < 1 s |
| plain, runtime in the page cache | 0.369 s (0.364–0.373) | 0.592 s (0.589–0.597) | |
| warm: forked from a parked template | 0.097 s (0.096–0.099) | 0.273 s (0.271–0.275) | < 300 ms |

App CPU time to the first frame, warm: UIKitTemplate 135 ms, SandboxDemo
357 ms (all threads; the main thread's path is shorter).

## Density: SandboxDemo, N copies launched together (`scripts/density-bench.py`)

Memory after 10 s settle and 10 s idle (`smaps_rollup`); fork-server totals
include the template (5.0 MB USS).

| N | launched (plain / fork) | launch median (plain / fork) | PSS / USS per copy, plain (MB) | PSS / USS per copy, fork (MB) | PSS total (plain / fork, MB) | CPU per frame |
|---|---|---|---|---|---|---|
| 1 | 1 / 1 | 0.83 / 0.28 s | 392.4 / 392.3 | 364.8 / 342.4 | 392 / 392 | 5.4 ms |
| 2 | 2 / 2 | 0.59 / 0.28 s | 218.7 / 45.2 | 207.2 / 44.7 | 438 / 434 | 6.1 ms |
| 8 | 8 / 8 | 0.63 / 0.30 s | 88.0 / 44.4 | 84.9 / 42.1 | 705 / 690 | 7.3 ms |
| 32 | 32 / 32 | 1.29 / 0.78 s | 55.3 / 44.4 | 52.9 / 42.1 | 1772 / 1700 | 11.1 ms |

No crashes, no hung copies (also 128 of 128 in four further N=32 runs).
At N=1 every framework page the copy maps counts as private.

Before these fixes, the same box measured 198 MB USS per copy at N=8 and
N=32 (two host-side leaks, below), and 1–3 of 32 copies crashed or hung.

## Correctness on the box

`cargo test --release -p sable --test zygote --test real_runtime` with the
lab's runtime and apps: the Foundation fixtures print what the real Simulator
printed (plain and through the fork server), forked launches have their own
pid, random numbers and UUIDs, and UIKitTemplate and SandboxDemo render
byte-identical first frames with and without the fork server. All passed.

## What changed (sable-zygote)

- 4c20b72, d8e0aa8, 7216063, 2864775: workloop changes are checked against
  libdispatch's queue state as XNU does (ESTALE); wakes are never dropped
  and a wake that arrives before its wait is kept; a servicer blocked in a
  sync wait hands servicing on. Fixes libdispatch's "Invalid wlh state"
  trap and the hangs before the scene.
- 41c70b9: a fixed 4 MB mmap threshold, so freed frame-sized buffers go back
  to the kernel (they stayed in per-thread arenas).
- bc7caf6: a thread's alternate signal stack is unmapped when it ends (one
  per mk_timer arm, 60 a second while animating).
- 5ef1396: protection changes walk only the regions they overlap.
- 93180b8: an entitlements blob that tells libsystem_trace there are no log
  Mach ports (about 430 failed diagnosticd lookups per launch).
- 0aec7fc, 84ad31e, d85d592: cold-start prefetch of the ranges and files the
  first launch touched, read from 8 threads.
