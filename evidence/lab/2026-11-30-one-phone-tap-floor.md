# Where one-phone tap latency accrues

At one phone, a tap can wait for two separate stages of the display cycle. UIKit receives the event and queues it for the window. After the handler updates a layer, that change can wait for a subsequent compositor pass. On a dedicated c8g.large with taps spread across the 60 Hz period, the control spent median **2.0 ms** between UIKit’s dispatcher and window, then **10.5 ms** between the visible layer update and the render that first showed it. Sending the event to the guest input reader took 0.03 ms. [Run conditions, experimental diff and stage statistics](2026-11-30-one-phone-tap-floor.json) · [Individual tap sequences and timestamps](2026-11-30-one-phone-tap-floor.jsonl.gz)

The earlier deadline reduced fixed-cadence p99 from **35.76 to 28.83 ms** in the first pair and from **35.09 to 26.39 ms** in the reverse-order pair. Every dedicated-host tap matched its own visible frame. The 16 ms p99 target remains open. The scheduling change is recorded as an experimental diff.

## Dedicated Graviton

The fixed-cadence runs used the existing density driver at one phone, two taps per second, batch size 16, a 20-second settle, and a 90-second observation window. They ran in control, candidate, candidate, control order with the release engine. The final two stage-traced runs explicitly varied tap phase. All runs used the same two-vCPU, 4 GiB host, app, runtime, geometry and input coordinates. Each traced phase bin had 12 measured taps per build. [Original per-run outputs and frame traces](2026-11-30-one-phone-tap-floor-graviton-raw.tar.gz)

| One-phone run | Visible p50 (ms) | Visible p99 (ms) | Under 16 ms | Matched / attempted | Timeouts |
|---|---:|---:|---:|---:|---:|
| Control 1 | 18.6 | 35.8 | 80 | 180 / 180 | 0 |
| Earlier deadline 1 | 12.8 | 28.8 | 177 | 180 / 180 | 0 |
| Earlier deadline 2 | 8.7 | 26.4 | 159 | 180 / 180 | 0 |
| Control 2 | 20.1 | 35.1 | 21 | 180 / 180 | 0 |
| Control, varied phase | 16.0 | 28.5 | 48 | 96 / 96 | 0 |
| Earlier deadline, varied phase | 9.9 | 20.7 | 84 | 96 / 96 | 0 |

| Stage, median ms at varied phase | Control | Earlier deadline |
|---|---:|---:|
| Daemon pre-write → guest input reader | 0.03 | 0.03 |
| Reader → guest main thread | 0.07 | 0.06 |
| Main thread → UIKit event fetcher | 0.05 | 0.05 |
| Fetcher → UIKit event dispatcher | 0.09 | 0.09 |
| Dispatcher → window handler entry | 2.04 | 1.95 |
| Window entry → visible layer updated | 1.29 | 1.28 |
| Layer updated → qualifying render begins | 10.49 | 0.75 |
| Render begins → frame-ring call | 2.37 | 2.08 |
| Frame-ring call → daemon receives frame | 0.16 | 0.15 |

The largest median reduction on Graviton was between updating the visible layer and starting the render carrying it, from 10.49 to 0.75 ms. For taps arriving 8.3–14.6 ms into the refresh period, the candidate commonly avoided an extra refresh. At 14.6–16.7 ms, p50 remained about 20 ms on both builds. These are phase-dependent delays, so the 28 ms one-phone p99 from the earlier density sweep is not a minimum for every tap.

The control’s window-handler stack passed through UpdateCycle’s driver, UIKit’s update sequence, and its preprocessed event queue. This places the dispatch wait after the fetcher callback. A rendered animation frame can therefore reach the daemon while UIKit still holds the touch. The [previous density sweep](2026-11-30-visible-tap-density.md) used the first published frame containing the exact tap sequence.

| Measured phase after grid tick (ms) | Control taps | Control p50 (ms) | Candidate taps | Candidate p50 (ms) |
|---|---:|---:|---:|---:|
| 0.0–2.1 | 12 | 6.4 | 12 | 6.4 |
| 2.1–4.2 | 12 | 4.7 | 12 | 4.7 |
| 4.2–6.2 | 12 | 15.8 | 12 | 15.8 |
| 6.2–8.3 | 12 | 13.8 | 12 | 13.8 |
| 8.3–10.4 | 12 | 28.2 | 12 | 9.7 |
| 10.4–12.5 | 12 | 26.3 | 12 | 10.0 |
| 12.5–14.6 | 12 | 22.1 | 12 | 6.6 |
| 14.6–16.7 | 12 | 20.1 | 12 | 20.0 |

## Timing the two waits

One SandboxDemo phone ran iOS 27.2 build `24B8117` with the iPhone 18 Pro profile (`iPhone19,2`, 1206 × 2622 at 3×), the small compositor animation, direct traps, the fork server, and one guest CPU. The driver sent two taps per second to the plus button at (251, 449) points, holding each for 60 ms. Each input kept its own FIFO sequence through UIKit delivery and the visible marker. Missing responses include every attempted tap whose first matching frame could not be certified within 250 ms.

The phase experiment interleaved eight offsets after the start of the 16.67 ms compositor period (0, 8, 4, 12, 2, 10, 6, 14 ms). The driver scheduled against the arm64 counter. The actual phase uses the daemon’s pre-write timestamp. Four warmup taps were excluded per launch. A shared clock measured the input reader, guest main thread, UIKit fetch and dispatch callbacks, window handler, marker commit, qualifying render, ring call, and daemon notification. The guest compositor clock agreed with the daemon counter to within 0.031 ms in the local traces. Each frame was identified from its published pixels. No completion acknowledgment participated in this measurement.

The control answers UIKit’s deadline query with the next tick on the 60 Hz grid. The candidate offers one earlier deadline per touch-down. For the first eligible query within 18 ms of injection, it chooses the earlier of the grid tick and 1 ms after UIKit’s requested timestamp. Queries outside a 35 ms window use the ordinary grid. The candidate changes scheduling on the guest; the input and notification FIFOs retain their original formats. The JSON includes the exact experimental diff against `67ee5f2`.

## Local verification

The local Linux arm64 VM shared its Mac host. Two traced control runs bracketed two candidate runs, with 64 attempts per launch. A second block used the same order without the guest stage probes, with 96 attempts per launch. The final block repeated that comparison at 128 attempts per launch after host load fell. Reported p99 uses the nearest rank across all attempts with missing responses ranked last. Individual stage medians use matched taps, and the fetch-to-dispatch split uses only intervals containing one identified callback of each kind. The medians describe their respective distributions and need not add to the end-to-end median.

With the marker disabled, all three ordinary counter screens matched pixel for pixel between builds. All six full-frame hashes also matched with the red square frozen at 0.15, 0.50, and 0.85 seconds, before and after tapping plus. Both builds passed the real-runtime end-to-end input and rotation tests, including the software keyboard, typing, and gestures. Both published zero frames in two eight-second idle windows. Process CPU was 0.12% and 0.25% of one core for the control and 0.00% and 0.62% for the candidate. Those short samples do not resolve a sub-percentage-point change.

| Local runs without guest traces | Control p50 / p99 (ms) | Candidate p50 / p99 (ms) | Missing, control / candidate |
|---|---:|---:|---:|
| First block, 192 taps per build | 26.3 / 89.9 | 12.3 / unavailable | 0 / 2 |
| Repeat, 256 taps per build | 27.1 / 221.4 | 15.6 / 64.0 | 1 / 1 |

In the stage-traced local runs, three candidate taps timed out. Their window deliveries occurred 283, 310, and 392 ms after the daemon started the tap. All three entered the guest main thread within 24 ms. Those misses are included in the recorded results. The early local block and its repeat show why a short run on the shared host cannot establish an absolute latency floor.

The first four host launches produced zero attempts because sabled could not locate the renamed engine executable. Their failed launch records are in the raw archive. The successful comparison set `SABLE_ENGINE_BIN` to the uploaded executable and retained the workload settings and build hashes.
