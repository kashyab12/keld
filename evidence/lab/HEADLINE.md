# Sable and Apple Simulator density on SandboxDemo, 2026-11-30

At the 30 fps target, Sable ran **256 phones** on a Graviton4 server and Apple Simulator ran **10** on an M4 Mac mini. Both ran SandboxDemo on iOS 27.2 with the same compositor animation and two taps per second per phone. At the 60 fps target, Sable ran **96 phones**. No completed Simulator step reached 60 fps. One Simulator alone presented 40.3 fps.

## Measurements

| | Sable on Linux, commit `e66691b` | Apple Simulator, Xcode 27.2 |
|---|---|---|
| Host | c8g.16xlarge, 64 vCPU, 128 GiB | mac-m4.metal, 10 cores, 24 GiB |
| Hourly rate used in the lab | $2.552 | $1.23, dedicated host with a 24-hour minimum |
| Highest tested count passing 30 fps | 256 phones, median 33.9 fps, slowest 28.3 | 10 phones, median 32.9 fps, slowest 26.8 |
| Highest tested count passing 60 fps | 96 phones, median 58.9 fps, slowest 58.1 | 0 |
| Median startup time | App process spawn to first frame took 0.78 s at 96 phones and 1.46 s at 256 | Fresh device boot to ready took 26.2 s alone and 132.1 s at 10 concurrent boots |
| Additional host memory per phone | 50.9 MiB at 96 phones and 48.4 MiB at 256. Median private memory was 41.2 MiB at 256. | 5.91 GiB alone and 1.71 GiB per phone at 10 |
| Median CPU per phone | 0.38 vCPU at 96 phones and 0.25 at 256 | 0.55 core alone and 0.37 at 10 |
| Tap to next frame, p50 / p99 | 7.4 / 73.2 ms at 96 phones and 17.0 / 469.4 ms at 256 | 0.87 / 507 ms alone and 11.68 / 2,006 ms at 10 |

The Sable sweep ended at 256 on this commit, so its 30 fps result is a lower bound. The 12-phone Simulator attempt exceeded the sweep's 40-minute limit before it produced a sample. The startup measurements have different endpoints. Tap latency exceeded the 16 ms p99 target on both hosts at their highest passing counts. [Sable measurements](2026-11-30-headline-c8g.16xlarge.json) · [Simulator measurements](2026-11-30-sandboxdemo-mac-m4.metal.json)

## Density per dollar and per GiB

At the highest measured counts passing 30 fps, Sable delivered **12.3× as many phones per dollar** and **4.8× as many per GiB of installed RAM**. The cost ratio cleared the 10× target. The installed-memory ratio fell short. The run used 12.10 GiB of additional host memory on the 128 GiB server. [Density targets](../../docs/bar.md)

| At 30 fps | Sable, 256 phones | Simulator, 10 phones | Sable / Simulator |
|---|---:|---:|---:|
| Phones per dollar at the recorded hourly rates | 100.31 | 8.13 | 12.3× |
| Phones per GiB installed | 2.00 | 0.417 | 4.8× |
| Phones per GiB of additional host memory | 21.15 | 0.586 | 36.1× |

The last row divides by the drop in Linux `MemAvailable` (12,392.9 MiB) and the increase in macOS active, wired and compressor pages (17.07 GiB). At 60 fps Sable delivered 37.6 phones per dollar-hour. For context, the separate published iphone-sandbox baseline reports 6–8 phones on a 24 GiB M2. At the recorded $0.878/h M2 rate, that gives 6.8–9.1 phones per dollar-hour. [Published baseline as cited in the bar](../../docs/bar.md)

## Simulator sweep

| Requested phones | Booted and launched | Median boot (s) | Median / slowest fps | Tap p50 / p99 (ms) | Host used (GiB) |
|---:|---:|---:|---:|---:|---:|
| 1 | 1 | 26.2 | 40.3 / 40.3 | 0.87 / 507 | 11.01 |
| 2 | 2 | 39.6 | 38.2 / 37.9 | 7.10 / 1,509 | 18.69 |
| 4 | 4 | 68.8 | 30.0 / 27.4 | 12.97 / 3,015 | 19.26 |
| 6 | 6 | 86.0 | 30.0 / 2.1 | 13.97 / 6,613 | 19.62 |
| 8 | 8 | 85.0 | 35.3 / 25.1 | 12.23 / 1,519 | 19.75 |
| 10 | 10 | 132.1 | 32.9 / 26.8 | 11.68 / 2,006 | 20.04 |
| 12 | Timed out | — | — | — | — |

The 12-phone step ran from 14:37:19 to 15:17:19 UTC and exited with status 142 when its alarm fired. The sweep stopped there. Eleven phones were outside the sweep. At six phones the median passed the 30 fps threshold even though one phone averaged 2.1 fps.

## Sable CPU settings and the later run

The Sable headline uses the original `e66691b` sweep with `SABLE_CPUS` unset. On that commit the engine reported the host's online CPUs, capped at 64. A later direct-engine run on `b604967`, also with the setting unset, launched every copy and measured 23.8, 27.9 and 27.2 fps at 256, 288 and 320 phones respectively.

The zygote investigation traced the change to `ddbcd18`. That commit introduced a one-vCPU default in `sabled`. The benchmark launched the engine directly and skipped that default. In the investigation's paired 256-phone runs on `b604967`, setting `SABLE_CPUS=1` raised the median from 21.4 to 32.9 fps and reduced median CPU per phone from 43.5% to 26.0%. The highest passing count above 256 with that setting remains unmeasured.

The updated direct-engine driver records the exact `SABLE_CPUS` setting in its JSON. Its default is one vCPU. A valid `SABLE_PHONE_CPUS` supplies the daemon-wide default, and an explicit launch value in `SABLE_CPUS` takes precedence.

## Method

Both hosts ran the same SwiftUI Simulator build on the iPhone 18 Pro device type with iOS 27.2 (24B8117). The agent's `SABLE_AGENT_TEST_ANIMATION=small` animates a 60-point square. Each phone also received two taps per second. The pass thresholds were median presented rates of 29.4 and 58.8 fps (98% of target).

- **Sable.** The clean c8g.16xlarge ran Sable's own libsystem. The driver launched all copies together through `sable sim --zygote`, settled for three seconds, then counted frame notifications for ten seconds. It sampled each forked app's CPU and memory through procfs. The driver requires 90% of copies to launch. Every copy launched at every tested count. [Sable driver](../../scripts/lab/bar_remote.py)
- **Simulator.** With the Linux VM stopped, the driver created fresh devices, booted them concurrently, installed SandboxDemo and injected the same agent at launch. It sampled IOSurface frame changes over 20 seconds and excluded the first two seconds from frame-rate and latency calculations. Every phone had to launch for a step to pass. The driver allowed up to ten minutes for host load to fall before each step. At four phones that wait expired. [Simulator driver](../../scripts/baselines/sim_density.py) · [Sweep and timeout](../../scripts/baselines/sim-density-sweep.zsh)
