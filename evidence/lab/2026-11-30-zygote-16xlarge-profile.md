# Frame copies and phone density on 64 Graviton4 CPUs

With the agent built from main, the dirty-rectangle frame ring lifted 192 animating SandboxDemo phones on a c8g.16xlarge from 49.0 to 52.2 median fps. At 144 phones, host CPU fell from 91.8% to 86.2% and p99 tap-to-frame latency fell from 34.9 to 30.4 ms. The 144-phone run still missed the lab's 58.8 fps threshold by 0.3 fps. The earlier sweep with the lab-installed agent passed at 144 phones. The separate render-branch agent passed at 176 phones and missed at 184.

## The N=256 bisect

The direct-engine benchmark used the same copy of `bar_remote.py` from `b604967`, its `--density-only --zygote --n 256` workload, and the same lab-installed agent throughout. All 256 phones launched in each run.

| Engine | Per-phone CPU budget | Median fps | CPU per app | Median USS (MiB) |
|---|---|---:|---:|---:|
| `e66691b` | engine default | 31.0 | 26.6% | 41.2 |
| `6ca52ed` | engine default | 32.6 | 26.1% | 41.2 |
| `ddbcd18` | engine default | 21.2 | 41.6% | 48.3 |
| `3b69400` | engine default | 22.5 | 38.9% | 48.3 |
| `67a57e3` | engine default | 22.0 | 49.1% | 48.4 |
| `b604967` | engine default | 21.4 | 43.5% | 48.5 |
| `b604967` | `SABLE_CPUS=1` | 32.9 | 26.0% | 40.0 |

The first bad revision was `ddbcd18`. Its parent is an ancestor of the good endpoint. It changed the workqueue's parallelism limit from one CPU to the phone's CPU budget. The direct benchmark left that budget unset, so each phone saw the host's 64 CPUs. Repeating the bad endpoint with the daemon's default budget of one CPU recovered the frame rate, CPU and memory figures in one controlled change. This explains the earlier 23.8 versus 33.9 fps result. The following daemon measurements use the daemon's default budget.

A separate repeat on `b604967` counted the threads in each forked app via `/proc/<pid>/task`. With the CPU budget unset, all 256 launched with 69–70 threads each (median 69) and ran at 21.2 median fps. The scheduled shutdown interrupted the one-CPU thread-count repeat. The earlier one-CPU throughput and memory measurements completed. The lab driver now passes the per-phone budget explicitly (`2a69b69`).

## The daemon workload

`scripts/lab/sabled_density.py` creates one daemon, imports the existing iOS 27.2 runtime by reference, then launches N SandboxDemo phones using one warm template. Each phone displays the small compositor animation at 1206 × 2622 pixels and receives two taps per second. After a 20-second settle, the driver counts frames for 30 seconds. Its gate requires a median of at least 58.8 fps and at least 90% of phones producing frames. Tap latency is touch-down to the next presented frame. These rows use the same lab-installed agent throughout.

| N | Engine | Median / p5 fps | Tap p50 / p99 (ms) | Host CPU |
|---:|---|---:|---:|---:|
| 128 | `1a9b711`, whole rows | 59.2 / 59.1 | 8.8 / 23.5 | 75.3% |
| 136 | whole rows | 58.5 / 58.2 | 9.2 / 29.6 | 84.4% |
| 136 | `e83641e`, dirty rectangles | 59.3 / 59.2 | 8.8 / 22.0 | 73.6% |
| 144 | whole rows | 58.0 / 57.8 | 9.1 / 33.7 | 87.8% |
| 144 | dirty rectangles | 59.0 / 58.9 | 9.2 / 25.9 | 79.3% |
| 152 | whole rows | 57.0 / 56.6 | 9.6 / 36.0 | 91.4% |
| 152 | dirty rectangles | 58.4 / 58.1 | 9.4 / 30.2 | 84.5% |
| 192 | whole rows | 48.2 / 46.2 | 11.5 / 56.9 | 98.5% |
| 192 | dirty rectangles | 53.0 / 52.3 | 11.3 / 47.7 | 97.3% |

The compositor reported a typical moving rectangle of 196 × 180 pixels. Copying that change as full rows moved 868,320 bytes. The rectangle itself occupies 141,120 bytes. Each slot in the two-slot ring must also incorporate the previous frame's changes. Copying overlapping rectangles separately gave 57.2 fps and 89.8% CPU at N=152 (`5aef3a2`). Combining them when their bounding rectangle costs fewer bytes restored 58.4 fps and 84.5% CPU.

## Matched main builds and the render branch

For the release comparison, both engines used the same agent built from `f10c80b` and the same installed runtime and app. `d5829a5` contains the rectangle change, slot invalidation before writing, and full repaint on a frame-number gap. Every phone launched and presented throughout. The [raw measurements](2026-11-30-zygote-16xlarge-profile.json) identify each agent binary by SHA-256.

| Phones | Engine | Agent | Median / p5 fps | Tap p50 / p99 (ms) | Host CPU |
|---:|---|---|---:|---:|---:|
| 136 | `d5829a5` | main | 58.9 / 58.7 | 8.8 / 27.2 | 82.3% |
| 144 | main `f10c80b` | main | 57.8 / 57.5 | 9.2 / 34.9 | 91.8% |
| 144 | `d5829a5` | main | 58.5 / 58.3 | 8.7 / 30.4 | 86.2% |
| 192 | main `f10c80b` | main | 49.0 / 47.0 | 11.3 / 52.6 | 98.8% |
| 192 | `d5829a5` | main | 52.2 / 51.2 | 10.8 / 48.3 | 98.3% |
| 176 | `d5829a5` | render `949b38d` | 59.8 / 59.1 | 8.2 / 37.6 | 96.2% |
| 184 | `d5829a5` | render `949b38d` | 58.8 / 58.0 | 8.7 / 37.8 | 97.8% |
| 192 | `d5829a5` | render `949b38d` | 57.7 / 56.7 | 8.9 / 39.7 | 98.5% |

At 184 phones, the median rounds to 58.8 fps, but the driver checks the unrounded median and recorded a miss. The highest tested passing point was 136 phones with the main agent and 176 with the render agent.

The render branch includes frame-grid scheduling, extra input-triggered frames and status-bar changes. Its frame count includes frames presented between display ticks in response to input. At 192 phones the render agent took 30.2 seconds to bring every phone up, versus 3.0 seconds with the main agent. A diagnostic build that set each phone's frame-grid origin at first use reduced the 192-phone median to 56.1 fps. That change was discarded.

## Where the host spent its time

At N=192 on `1a9b711`, `mpstat` measured 90.39% user, 7.97% system and 1.57% idle. In a six-second system-wide `perf record -a -g`, 9.59% of samples were in the kernel. The largest kernel symbols were `finish_task_switch` (1.26% of all samples) and `_raw_spin_unlock_irqrestore` (0.94%). The previous 29.5% system time was absent. About 17% of all samples were in host libc with the frame-ring copy on the stack.

At N=160 after the first rectangle change (`3f6bf1c`), 53.1% of samples were in the first dyld cache file, 16.5% in Sable's libsystem_platform, 12.0% in host libc and 10.3% in the kernel. The largest symbolized guest sites were QuartzCore's A8 image sampler (8.2% at its hottest instruction), ARGB8 image sampler and scan converter. Host libc still showed `FrameRing::put` on the stack.

On that same build, 40 phones sharing CPUs 0–15 reached 59.7 fps at 1.91 instructions per cycle. With the same 2.5 phones per CPU across all 64 CPUs, 160 phones reached 57.7 fps at 1.23 instructions per cycle. Backend-stalled cycles grew from 37% to 59% of measured cycles. Distinguishing cache misses from DRAM bandwidth saturation would require additional counters. A separate N=160 trial on `5aef3a2` confined each phone's threads to four CPUs or one CPU. It produced 56.5 and 54.1 fps respectively, against 56.2 fps unpinned. The product keeps its existing affinity policy.

## Pixel and runtime checks

The regression test compares every published byte with the current source frame for overlapping, disjoint, clipped and empty damage, a skipped frame, and one-, two- and four-slot rings. In a separate end-to-end check, the 1-slot and 2-slot rings each reproduced every byte of the 5,935,104-byte SandboxDemo reference screenshot before and after a tap. The tapped frames were numbers 11 and 26, respectively, so both checks exercised slot reuse.

Rust 1.93.1 formatting, Clippy with warnings denied, and the release workspace suite passed. On the merged branch, one full real-runtime run missed a SandboxDemo tap in two tests. Both test targets passed with the same fixtures on an immediate retry. A subsequent complete run of `scripts/real-runtime.sh` passed. The optional ten-minute animation soak was skipped.

Each performance workload ran alone on the handed-over lab host. AWS confirmed that the instance terminated after the measurements.

## Why the render agent took 30.2 seconds to launch 192 phones

On engine `d5829a5`, all 192 phones reached their first frame with both agents. The main agent took 3.0 seconds and render agent `949b38d` took 30.2 seconds. The launch timer starts after installation and template prewarming. The driver launches 16 phones concurrently, waits for every HTTP launch response in that batch, then starts the next 16. Each response waits for the phone’s first frame. The 27.2-second increase amounts to 2.27 seconds per batch averaged over 12 batches. The driver retained the overall times and removed the per-phone logs when it stopped the daemon. [Graviton results](2026-11-30-zygote-16xlarge-profile.json) · [Density driver](../../scripts/lab/sabled_density.py)

A local Linux arm64 replay used the two saved agent binaries, the iOS 27.2 runtime, the iPhone 18 Pro device profile and SandboxDemo’s small animation. The table gives independent medians of three sequential launches per configuration after discarding the first launch. All stage boundaries use the observer’s monotonic clock. The child-running and engine first-frame markers come from the log stream. Delivery ends when the first frame notification arrives on the ring FIFO. [Individual timestamps](2026-11-30-render-launch.json)

| Agent | Start to child running | Child running to first-frame marker | Marker to ring notification | Start to ring notification |
|---|---:|---:|---:|---:|
| Main | 387 ms | 254 ms | 12 ms | 656 ms |
| Render | 393 ms | 2,482 ms | 16 ms | 2,912 ms |
| Render with measured exclusion rectangle | 498 ms | 290 ms | 7 ms | 722 ms |

Before setting up the scene, the render agent’s `sable_exclusion_area()` loads `SpringBoardUIServices` to look up the Dynamic Island’s size and position. Guest timestamps immediately around `dlopen` measured 1.806, 2.151 and 4.596 seconds. Disabling status-bar drawing still reached that call. The local increase of 2.23 seconds between child launch and the first-frame marker accounts for the scale of the Graviton batch delay.

Passing the rectangle that the framework returned via the existing `SIMCTL_CHILD_SABLE_EXCLUSION_AREA` override bypassed this lookup in the same render binary. Median time to notification fell by 2.19 seconds. In a separate static-screen check with the status bar enabled, the full 12,648,528 bytes of frame 1 had the same SHA-256 in all three ordinary launches and all three override launches. The rectangle and hashes are in the timestamp file. That test measured the manual override on one phone. The following runs exercised the integrated agent’s automatic selection at 192 phones.

## Integrated geometry at 192 phones

The integrated agent brought all 192 phones up in **2.8 s** in both runs. Its immediate parent took **28.5 s** and **29.0 s** to do the same work. Both agents included the keyboard and used the same `d05874f` engine with its rectangular frame ring. Only the agent’s source for the sensor geometry differed. Neither launch supplied an exclusion-area override. [Build identities, stage timings and density rows](2026-11-30-integrated-render-192.json)

The lab volume identified the profile as iPhone 18 Pro (`iPhone19,2`), iOS 27.2 build `24B8117`, at 1206 × 2622 pixels and 3× scale. The framework returned a portrait exclusion rectangle with origin (153⅔, 14) and size (94⅔, 36⅔) points, rounded here. Four static launches per agent on each host produced the same SHA-256 over all 12,648,528 bytes of the first frame. The same digest matched the earlier manual-override test.

On the c8g.16xlarge, single-phone launches with the small animation isolated the change to initialization. Each column gives an independent median of three launches per agent after its first launch. On the local Linux arm64 host, the corresponding total times were 5.80 s and 0.67 s.

| Agent | Start to child running | Child to first-frame marker | Marker to ring notification | Start to notification |
|---|---:|---:|---:|---:|
| Framework lookup, `d663e7d` | 13.94 ms | 1,986.18 ms | 2.38 ms | 2,002.52 ms |
| Integrated geometry, `d05874f` | 13.95 ms | 193.78 ms | 2.36 ms | 210.09 ms |

The 64-vCPU host ran one density workload at a time, in the order below. Each used SandboxDemo’s small animation, the fork server, one guest CPU, 12 batches of 16 phones, 20 seconds to settle, then 30 seconds of measurement with two taps per phone per second. All 192 phones launched and presented frames in every run.

| Run | Geometry source | All up | Median fps | Tap p50 | Tap p99 |
|---:|---|---:|---:|---:|---:|
| 1 | Framework | 28.5 s | 57.4 | 9.0 ms | 40.8 ms |
| 2 | Integrated | 2.8 s | 57.9 | 8.9 ms | 39.8 ms |
| 3 | Integrated | 2.8 s | 57.0 | 9.1 ms | 41.0 ms |
| 4 | Framework | 29.0 s | 57.6 | 8.9 ms | 38.4 ms |

The change saved 25.7–26.2 seconds across the 12 launch batches. Frame rate and tap latency showed no consistent change across these repeats. All four medians fell below the lab’s 58.8 fps gate.
