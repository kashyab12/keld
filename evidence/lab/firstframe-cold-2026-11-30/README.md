# FirstFrame’s first launch in a fresh Sable store

Both original launches waited for the first fork-server template. The lab’s runtime registrations lacked the rewrite index normally generated at runtime import. The arm64 engine therefore scanned 2,105 MiB of executable dyld shared-cache mappings for thread-register instructions. Subsequent phones reused the template. The 232.7 ms median includes all 30 phones in the second series.

| Original store | Last small patch record | First large record | Second large record | Template listening | Launch to verified red |
|---|---:|---:|---:|---:|---:|
| 5 phones | 0.062 s | 8.998 s | 19.289 s | 21.981 s | 25.061 s |
| 30 phones | 0.022 s | 4.354 s | 9.643 s | 10.316 s | 10.764 s |

The first four columns of timings start at creation of the template lock. The patch records bracket 19.23 s and 9.62 s around the two scans and intervening mapping work. The PID file marks the listening template. Install begins prewarming asynchronously, so launch has a separate client clock. Reading and validating red took 143 ms and 18 ms respectively. The original stores lack CPU and I/O counters that would allocate the exact difference between the two launches. [Original timestamps and requests](original-stores.json)

## Matched comparison

The treatment ran the existing import-time indexer in each fresh store before daemon startup. It found one rewrite site in 1,565 MiB and none in 540 MiB. Both arms used the unchanged lab binary, agent and signed app, verified against the manifest, the driver from `693308d`, and three new phones per store. The M3 Max ran the original OrbStack arm64 image, two-CPU quota, 4 GiB memory limit, isolated loopback network, and existing read-only iOS 27.2 (24B8117) runtime. The iPhone 18 Pro rendered at 1206 × 2622 and returned 402 × 874 screenshots. Host load and page cache were uncontrolled. Both arms enabled engine timing. The last four legs also collected kernel counters after each workflow.

| Order | Store | Prepare, ms | Template fork point, ms | First verified red, ms | Next two phones, ms | Prepare + first workflow through tapped blue, ms |
|---|---|---:|---:|---:|---:|---:|
| 1 | Baseline | 23 | 9,664 | 10,711 | 149 / 168 | 11,050 |
| 2 | Indexed | 2,640 | 558 | 789 | 115 / 126 | 3,575 |
| 3 | Indexed | 731 | 467 | 597 | 292 / 139 | 1,454 |
| 4 | Baseline | 6 | 1,279 | 1,490 | 352 / 414 | 1,703 |
| 5 | Indexed | 1,002 | 322 | 543 | 125 / 276 | 1,704 |
| 6 | Baseline | 1 | 573 | 723 | 130 / 145 | 822 |
| 7 | Baseline | 2 | 1,146 | 1,394 | 132 / 141 | 1,520 |
| 8 | Indexed | 746 | 448 | 598 | 145 / 108 | 1,502 |

Median first launch fell from **1,442 ms to 597 ms** across four stores per arm. Repeat medians were 147 and 132 ms across eight phones per arm. Charging preparation to the first workflow gave **1,611 ms and 1,603 ms**. This sum includes create, boot, install, launch, red, tap and blue. It excludes container and daemon startup and deletion. Indexing improves launch latency when the runtime is prepared. These data establish no reliable total savings for one workflow that builds its own index.

## Runtime initialization, I/O and GUI work

| First phone, median elapsed in ms | Baseline | Indexed |
|---|---:|---:|
| Template start to entering dyld | 8 | 9 |
| Template start to dyld’s pre-initializer checkpoint | 1,156 | 437 |
| Template start to fork point | 1,212 | 458 |
| Launch proxy waiting to connect | 1,225 | 455 |
| Forked child start to dyld main | 50 | 33 |
| Dyld main to published first frame | 117 | 104 |
| Raw red screenshot and client validation | 9 | 10 |
| Tap through verified blue | 74 | 74 |

Template times are cumulative. The launch proxy overlaps template creation, and the child has its own clock. In the 10.711 s reproduction, the proxy waited 9.754 s to connect. The child reached main in 525 ms and published the frame 345 ms later. Reading and validating red took 19 ms. The template used 10.55 s aggregate CPU by its 9.66 s fork point. The later instrumented baselines recorded 47,591 and 49,858 template minor faults, against 3,822 and 5,477 indexed. All four reported zero Linux major faults and block-read bytes. These counters cannot measure physical I/O on the Mac side of the runtime mount. [Requests, process counters and timing logs](runs.jsonl.gz)

## Correctness and reproduction

All 24 measured workflows returned the original full-image hashes for red and tapped blue on the first attempt. Each store also ran two phones together. The first stayed blue while the second launched red, and later reads confirmed both colors. All final device lists were empty. Child logs confirm Landlock and seccomp. An earlier harness setup omitted the device-type registration link. Its three driver attempts and one isolation setup failed at create and remain in the raw records as `baseline-1`. The corrected comparison starts at `baseline-2`. Across setup and measurement, 24 of 27 driver workflows succeeded. [All attempts](runs.jsonl.gz)

Place the driver extracted with `git show 693308d:scripts/lab/competitive.py` beside the probe. Start each leg with a new container and empty bind-mounted store at `/bench`. Mount the probe directory at `/probe`, the original release target at `/lab/target`, the agent directory at `/bench/agent`, the signed app at `/lab/FirstFrame.app`, the approved runtime at `/sim/root`, the iPhone 18 Pro device type at `/dtype` and the retained registration JSON at `/lab/runtime.json`. Keep all inputs read-only. Use image `sha256:e7dbf3a8004e32cae54f3610147b2a13534ceb2f3ea96a53e024c9739029c496` and the resource limits above. Run `python3 /probe/probe.py baseline` or `python3 /probe/probe.py indexed`. [Probe](probe.py) · [Registration fields](original-stores.json)
