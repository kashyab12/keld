# Rendering against the bar, Graviton (2026-11-30)

Box: `lab up graviton --clean --name render` (c8g.4xlarge, Graviton4, 16 vCPU,
32 GB, Ubuntu 24.04, load average under 0.5 before each run; nothing else ran
on it). Runtime iOS 27.2 (24B8117), SandboxDemo, iPhone 18 Pro (1206×2622).
Agent built on the controlling Mac from the commit named; `sable` from the same
tree. Script: `scripts/lab/render_bench.py` (uses `bar_remote.App`).

- full: `SABLE_AGENT_TEST_ANIMATION=full` (the whole window pulses in
  opacity, so every frame is a full frame), 10 s
- small: a 60 pt square moving, 10 s
- taps: N copies, 40 taps each on "+" (251, 449), each tap on an idle app
  (150 ms without a frame) at a random phase of the 60 Hz grid; touch-down to
  the next presented frame. One untimed warm-up tap per copy (first_tap).

| | before (b4a5bd8) | after (sable-render) |
|---|---|---|
| full: render ms p50 / p99 | 15.3 / 15.5 | 7.8 / 8.0 |
| full: fps, frame interval p99, CPU | 60.7, 16.8 ms, 100% | 60.1, 17.1 ms, 351% |
| small: fps, render ms p50, CPU | 59.7, 0.5, 4.4% | 60.0, 0.2, 3.2% |
| taps N=1: p50 / p90 / p99 / max ms | 12.9 / 17.9 / 18.8 / 18.8 | 4.3 / 5.3 / 5.3 / 5.3 |
| taps N=16 (640 taps): p50 / p90 / p99 / max ms | 11.2 / 18.0 / 18.9 / 19.0 | 4.5 / 5.4 / 9.5 / 14.7 |
| first tap after launch, N=1 / N=16 median | 19.9 / 17.9 ms | 20.0 / 21.2 ms |

Band count, full frame render ms p50 / p99 and CPU (before the status bar):
1: 15.2 / 15.4, 99%; 2: 11.1 / 11.2, 133%; 3: 9.5 / 9.6, 167%; 4: 8.5 / 8.6,
202%; 6: 8.0 / 8.1, 270%; 8: 7.7 / 8.0, 343%; 12: 7.3 / 7.7, 483%; 16: 7.5 /
9.5, 623%.

Pixels: frames byte-identical to b4a5bd8's for SandboxDemo and UIKitTemplate
(first frame, and after a tap on "+") with the status bar off. Status bar and
rotation diffs against the Simulator are in docs/real-runtime.md.

After merging main (60e5159: the workqueue answers QOS_MAX_PARALLELISM with
the CPU count; UIKit's update scheduler paces on the frame grid), default 4
bands, status bar on (battery frozen):

| | merged |
|---|---|
| full: render ms p50 / p99, fps, CPU | 5.3 / 6.1, 60.1, 358% |
| small: fps, render ms p50, CPU | 60.0, 0.5, 17.3% (main's agent alone: 17.0%) |
| taps N=1 (160 taps): p50 / p90 / p99 | 4.5 / 5.8 / 7.7 |
| taps N=16 (640): p50 / p90 / p99 / max | 4.6 / 5.6 / 7.2 / 13.0 |

Bands with CA's dispatch_apply parallel, status bar on: 1: 6.9 / 7.4 (277%);
4: 5.2 / 6.1 (357%); 8: 6.0 / 7.4 (474%). Tab switching (Counter, Notes,
List, Gestures) checked by screenshots.
