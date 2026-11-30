# The fork server as sabled's default, and cold start: Graviton, 2026-11-30

Fin zygote's own clean box: `lab up graviton --clean --name zygote`,
c8g.4xlarge (Graviton4, 16 vCPU, 32 GB, Ubuntu 24.04), us-east-2, an empty
EBS gp3 volume that never held a macOS file, filled by
`lab apps --target graviton-clean-zygote --no-build` (iOS runtime 24B8117,
device types as plists, the lab's agent and apps). Sable's own libsystem: no
macOS host libraries. Terminated after the runs; nothing else ran on it.
Sable: sable-zygote at 7bea54a.

## Launch to first frame (`scripts/launch-bench.py`, 7 runs, median, min–max)

Cold drops the page cache before each launch (the runtime comes from EBS).

| | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| plain, cold | 0.488 s (0.483–0.606) | 0.712 s (0.698–0.796) | < 1 s |
| through the fork server with no template, cold | 0.622 s (0.608–0.638) | 0.815 s (0.803–0.844) | < 1 s |
| plain, runtime in the page cache | 0.378 s (0.371–0.385) | 0.600 s (0.593–0.603) | |
| warm: forked from a parked template | 0.099 s (0.098–0.100) | 0.269 s (0.266–0.272) | < 300 ms |

SandboxDemo cold, by prefetch version (same box, 5 runs, median): none
4.03 s; ranges in file order 1.03 s; in launch phases 0.965 s; with dyld's
order sampled 0.94 s; plus the directories it looks things up in 0.71 s.

## Through sabled and MCP (`scripts/zygote-e2e.py`)

Each mode runs its own daemon. MCP `launch_app` returns after the first frame
with a screenshot; the times include it. First launch follows install, which
built the template in the background.

| | UIKitTemplate | SandboxDemo |
|---|---|---|
| launch_app, fork server: first / median of 6 | 0.127 / 0.151 s | 0.296 / 0.303 s |
| launch_app, plain: first / median of 6 | 0.400 / 0.401 s | 0.634 / 0.628 s |
| `sable run APP --device D`, fork server | 8.52 s ¹ | 0.643 s |
| `sable run APP --device D`, plain | 0.830 s | 0.618 s |

¹ The first launch with a new daemon home: the runtime's patch cache is
new, so that launch builds the TPIDRRO rewrite index (one pass over the 2 GB
cache text), once per imported runtime.

SandboxDemo on N phones launched together over MCP (memory after 10 s):

| N | launched (fork / plain) | launch median (fork / plain) | USS per app (fork / plain) | PSS per app (fork / plain) |
|---|---|---|---|---|
| 1 | 1 / 1 | 0.302 / 0.625 s | 42.1 / 44.0 MB | 108.0 / 118.0 MB |
| 8 | 8 / 8 | 0.338 / 0.678 s | 42.1 / 44.0 MB | 69.8 / 73.0 MB |
| 16 | 16 / 16 | 0.460 / 0.889 s | 42.3 / 44.2 MB | 59.0 / 61.3 MB |

One template per app served every phone (the CLI's, the MCP phone and the
16 density phones). Each template holds 0.8–0.9 MB of private dirty memory.
Its PSS is large (about 400–500 MB each) only because a parked template is
the one process mapping the shared-cache pages it touched; they are page
cache, shared with every launch, and stopping the template frees none of
them.

## Correctness on the box

`cargo test -p sable --test zygote --test real_runtime` with Sable's own
libsystem: the 4 zygote tests (Simulator output through the fork server;
per-launch pid, random numbers, UUIDs, HOME and TMPDIR, and one template
for launches with different homes; idle expiry and the memory cap;
byte-identical first frames) and the real-Simulator fixture comparison
passed.
