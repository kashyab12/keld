# Visible tap response across phone densities

The 16 ms p99 target was already exceeded with one phone on the dedicated 64-core Graviton. The two one-phone runs measured visible touch-down p99 at **28.37 ms** and **28.39 ms**. The next-frame timer on the same runs reported 4.1 ms and 4.2 ms. Across both runs, 120 of 120 attempts missed the 16 ms target. [Run data and build hashes](2026-11-30-visible-tap-density.json) · [Individual attempts](2026-11-30-visible-tap-density.jsonl.gz)

| Phones | All up (s) | Median fps | Next frame p99 (ms) | Visible p50 (ms) | Visible p99 (ms) | Missing / attempted |
|---:|---:|---:|---:|---:|---:|---:|
| 1 (first) | 1.3 | 64.0 | 4.1 | 26.7 | 28.4 | 0 / 60 |
| 8 | 0.2 | 62.0 | 4.4 | 20.8 | 22.8 | 0 / 480 |
| 32 | 0.5 | 64.0 | 6.4 | 28.7 | 35.1 | 0 / 1,920 |
| 64 | 1.0 | 63.4 | 8.9 | 23.6 | 37.0 | 0 / 3,840 |
| 96 | 1.5 | 63.3 | 12.3 | 25.5 | 40.6 | 0 / 5,760 |
| 128 | 1.9 | 62.9 | 18.1 | 28.5 | 48.6 | 0 / 7,680 |
| 160 | 2.5 | 61.2 | 31.5 | 39.8 | 82.8 | 7 / 9,600 |
| 192 | 3.0 | 56.3 | 42.0 | 56.9 | 127.1 | 1 / 11,520 |
| 1 (repeat) | 0.2 | 64.0 | 4.2 | 26.8 | 28.4 | 0 / 60 |

All phones launched and stayed up at every density. At 192 phones, only 310 of 11,519 matched tokens appeared in the very next numbered frame. Of 11,520 attempts, 3 produced a confirmed visible response in under 16 ms. The eight missing responses across the sweep were marked unverified because a ring slot could not be read for every candidate frame.

At 192 phones the separate marker-off control took 3.0 s to launch, sustained 56.5 median fps, and reported next-frame p99 of 45.9 ms. With the marker and reader enabled, these were 3.0 s, 56.3 fps, and 42.0 ms. Each setting had one full-density run.

## Low-density validation

On one phone in a local arm64 Linux container, the final agent produced 16 distinct, correctly sequenced response frames in 16 attempts. With the reference agent, the animation continued and the legacy timer returned 17 latencies, while all 19 attempted responses timed out. In a third run, a validation build suppressed the visible update for touch-down sequences congruent to 1 modulo 6. The reader counted exactly the five suppressed sequences as missing and matched the other 11, including taps immediately following a missing sequence. The table uses the dedicated Graviton for timing.

With benchmark mode disabled, the reference and modified agents produced identical full-frame SHA-256 hashes before and after a tap, at 1206 × 2622 BGRA pixels. The checked-in measurements include both hashes.

## What counts as a response

Each tap carries the touch-down’s input FIFO sequence. After UIKit delivers the matching touch to the window, a benchmark-only layer shows that sequence as 32 black or white cells preceded by a guard byte. The strip occupies 40 × 4 points above the plus button. The touch handler checks the injected HID timestamp and the began phase. Updating the layer uses the ordinary Core Animation transaction and rendering path. SandboxDemo still receives the tap and the red square keeps moving.

The timer starts in sabled immediately before it sends touch-down. On each frame notification the daemon records its monotonic arrival time, reads the strip from the published ring slot, and checks the slot’s frame number on both sides of that read. The response ends at the first notification showing the exact sequence. Repeated appearances retain the first timestamp. The endpoint is visible touch-down feedback. SandboxDemo also handles the button release, and the daemon returns the HTTP response after the finger hold.

The response distribution includes every tap request started during the 30-second window, including requests that finish afterward. An unread slot before the first confirmed match, a superseding token, a failed request, or no match within 250 ms counts as missing. The gate ranks misses above observed latencies and uses the nearest-rank p99 across attempts. A null result means that rank falls among the misses. The historical next-frame column retains its original window and percentile calculation over returned latencies. The per-attempt data also record the next-frame value for the same request where available.

## Reproducing the sweep

The agent and daemon came from commit `9f357a7`. The imported iOS 27.2 runtime was build `24B8117`. The iPhone 18 Pro profile (`iPhone19,2`) supplied 402 × 874 points at 3× scale with automatic geometry selection. Run the density driver on a dedicated c8g.16xlarge with the fork server, direct traps, one guest CPU, and a two-slot frame ring. Each phone runs the small compositor animation and receives two taps per second at (251, 449) points, with a 60 ms finger hold. The driver launches in batches of 16, lets the phones settle for 20 seconds, warms up input for two seconds, then samples for 30 seconds. Each density starts a fresh daemon. The first and last runs each have one phone.

```sh
SABLE_PHONE_CPUS=1 python3 scripts/lab/sabled_density.py \
  --n 1,8,32,64,96,128,160,192,1 --batch 16 --trap direct --animation small \
  --taps 2 --settle 20 --seconds 30 --stop-below 0 --tap-samples taps.jsonl
```

The benchmark enables the mark and pixel reader for the small SandboxDemo workload. Use `--no-tap-response` for the historical animation alone. Ordinary launches do not enable either probe.
