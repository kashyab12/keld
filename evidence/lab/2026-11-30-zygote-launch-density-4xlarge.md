# Swift conformance scan, frame-ring copies, tap latency: Graviton, 2026-11-30

Fin zygote's own clean box: `lab up graviton --clean --name zygote`, a
c8g.4xlarge (16 vCPU), terminated after the runs. Sable's own libsystem,
sandbox on, direct entry (main's default). Sable is sable-zygote on main
6ca52ed (before Fin kernel's workqueue change 67a57e3). A c8g.16xlarge
could not be started: the account's 256-vCPU quota was full.

## Launch: the shared cache's Swift tables (b3394e3)

Sable loads its own libsystem_kernel, _platform and _pthread. The iOS 27
simulator cache lists those paths too, so dyld_sim logs
`dylib-from-disk-to-override-cache` for each of them, and
`dyld_shared_cache_some_image_overridden()` returns 1 (608 calls in one
SwiftUI launch). On that answer libswiftCore's image callback registers
every image's conformance section instead of skipping the ones in the
cache. A tool that read libswiftCore's section list in a SwiftUI process
found 178 sections, all inside the cache: 118,699 records (GeoServices
15,212, SwiftUI 10,604, SwiftUICore 10,259, ...). Every conformance lookup
that missed libswiftCore's own cache scanned all of them linearly. That was
the 20–22% of warm-launch CPU in
`swift_conformsToProtocolMaybeInstantiateSuperclasses`, even with dyld's
precomputed tables in use (about 2,975 `_dyld_find_protocol_conformance`
calls).

The three replacement images define no Swift conformances and no ObjC
metadata, so the cache's tables still describe every image correctly.
Before the initializers (darwin/cacheopt.rs, so also before a zygote
template forks) Sable makes libdyld's `dyld_shared_cache_some_image_overridden`
return 0. With that, the same tool finds no sections registered.
`SABLE_SIM_CACHE_OVERRIDDEN=1` keeps dyld's own answer.

`scripts/launch-bench.py`, 7 runs, median:

| | UIKitTemplate | SandboxDemo |
|---|---|---|
| warm fork, dyld's answer | 0.096 s (123 ms CPU) | 0.260 s (340 ms CPU) |
| warm fork, cache tables trusted | 0.089 s (115 ms CPU) | **0.222 s (251 ms CPU)** |
| plain, page cache warm, dyld's answer | 0.361 s | 0.574 s |
| plain, page cache warm, trusted | 0.353 s | 0.535 s |

What a warm SandboxDemo launch spends now, from 4 `SABLE_PROFILE` runs with
the sandbox off (scene at 84 ms, first frame at 203 ms):

- libobjc 14%: class realization (`readClass`, `prepareMethodLists`,
  method lookup);
- libswiftCore 10.5%;
- QuartzCore's CPU rasteriser 10%;
- CoreFoundation 8%;
- dyld_sim 7% (load-command walks);
- Sable's libsystem_platform 7%.

## Density: what the kernel time was (15e68d1, 3c76054)

48 SandboxDemo phones through sabled, each running the compositor test
animation and tapped twice a second (`scripts/lab/sabled_density.py`), with
`perf record -a -g` for 8 s during the measurement window.

| | user | system | idle |
|---|---|---|---|
| before | 61% | 24% | 15% |
| frame ring mapped, not written with pwrite | 66% | 11% | 23% |

Before, busy samples split by the syscall in their stack: 73% user, 15.5%
pwrite64, 4.9% other kernel, 3.5% futex, 0.7% mmap. munmap and madvise were
under 0.1%, and no TLB-shootdown symbols appeared in the top. The pwrite was
`FrameRing::present_rows` copying each frame's changed rows into the
/dev/shm ring: the kernel's user copy (`__arch_copy_from_user`, 11.2%) plus
per-page folio locking (1.9%). Now the ring is mapped MAP_SHARED once, rows
are memcpy'd in, and the slot's frame number is a release store after them.
sabled also asks for 2 ring slots instead of 4. That halves the ring the
app maps, and each present rewrites only the rows changed since its slot
was last written.

| N (c8g.4xlarge) | fps median / p5 | tap→frame p50 / p99 | host CPU | USS per app |
|---|---|---|---|---|
| 48, before (direct; the earlier run) | 58.9 / 58.8 | (not measurable then) | 85.6% | 38.6 MB |
| 48, pwrite, 4 slots | 58.2 / 58.0 | 10.4 / 37.3 ms | 88.6% | 38.9 MB |
| 48, mapped ring, 4 slots | 58.7 / 58.5 | 10.3 / 34.4 ms | 81.2% | 87.1 MB |
| 40, mapped ring, 2 slots | 59.4 / 59.3 | 8.8 / 23.1 ms | 64.0% | 63.0 MB |
| 48, mapped ring, 2 slots | 59.1 / 58.9 | 9.1 / 27.0 ms | 76.4% | 63.0 MB |
| **52**, mapped ring, 2 slots | 58.9 / 58.6 | 10.0 / 30.6 ms | 82.7% | 63.0 MB |
| 56, mapped ring, 2 slots | 58.3 / 58.0 | 10.3 / 35.9 ms | 88.8% | 63.0 MB |

The c8g.4xlarge now holds 52 phones at 60 fps, up from 48. The 2-slot rows
were measured twice with the same result within 0.4 fps. USS now includes
the app's own frame ring (25 MB with 2 slots), because the app maps it.
These pages were already in /dev/shm before, counted in the host's memory
but not in the app's USS; host memory did not change.

At the limit the host is still about 20% idle while phones present 58.x
fps. So it is no longer CPU that caps N but frame pacing: the remaining
kernel time is scheduling and wakeups (`finish_task_switch` 2.5%,
`_raw_spin_unlock_irqrestore` 1.6%, futex). Fin kernel's workqueue change on
main (67a57e3, 3–4 threads per idle phone instead of 34–69) is the next
data point.

In steady state the animating app's own largest cost was QuartzCore's
`CA::OGL::Context::prepare_destination_` clearing its destination through
Sable's `memset` (about 11% of the host's busy CPU). A DC ZVA path for large
zero fills was tried and measured slower on Graviton4 (host CPU 83.7%
against 76.4% at N=48), so it was dropped.

## Tap latency through sabled (184b283)

Every input result now carries `latency_ms`: touch-down to the next
presented frame, bar_remote.py's definition. `tap` with `settle: false`
(HTTP and MCP) returns at that frame instead of waiting up to 5 s for a
still screen, which an animating app never gives. The density table above
uses it.
