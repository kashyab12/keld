# One huge server or many smaller ones? (2026-11-30)

Same real-app workload on three Graviton4 sizes: 2.0 SandboxDemo copies per vCPU (calibrated on
c8g.4xlarge to about 65% CPU), each running the compositor test animation and tapped twice a second,
launched in batches of vCPUs/4, settled 20 s, measured 30 s (`scripts/lab/sizes_remote.py`, driven by
`scripts/lab/experiments.py sizes TYPE`). Sable commit ae4a67d for every run, the macOS host libraries
(as on main at the time), us-east-2a, one fresh box per run, terminated after. Raw JSON beside this file.

| | c8g.4xlarge | c8g.16xlarge | c8g.48xlarge | c8g.48xlarge, NUMA-pinned |
|---|---|---|---|---|
| vCPUs / NUMA nodes / $ per hour | 16 / 1 / $0.638 | 64 / 1 / $2.552 | 192 / 2 / $7.657 | 192 / 2 / $7.657 |
| Apps (target / up / died during the run) | 32 / 31 / 1 | 128 / 127 / 0 | 384 / 384 / 1 | 384 / 377 / 54 (OOM-killed) |
| Apps per $-hour | 48.6 | 49.8 | 50.2 | (n/a: OOM) |
| Host CPU utilisation | 63.6% | 61.9% | 77.9% | 51.7% |
| fps per app, median / p5 | 58.5 / 28.2 | 47.5 / 44.7 | 32.5 / 23.0 | 45.9 / 38.9 |
| Frame time p99 | 26.6 ms | 100.1 ms | 349 ms | 258 ms |
| Tap → frame p50 / p99 | 11.8 / 52.3 ms | 16.7 / 119.5 ms | 63.3 / 3,249 ms | 41.0 / 436 ms |
| PSS / USS per app | 184 / 173 MB | 212 / 210 MB | 297 / 297 MB | 826 / 826 MB |
| Host memory used, 0 apps | 0.9 GB | 2.1 GB | 4.0 GB | 4.0 GB |
| Host memory added per app | 300 MB | 332 MB | 532 MB | 997 MB |
| Launch all (batched) | 5.5 s | 6.2 s | 92.7 s | |

## Conclusion

At this commit, **many c8g.4xlarge beat one big host**. Cost per app is the same at every size,
about 50 apps per dollar-hour, because price scales linearly with vCPUs. Quality falls with host size at
the same apps per vCPU:

- **Frame rate.** The median app drops from 58.5 to 47.5 to 32.5 fps.
- **Tails.** Tap p99 goes from 52 ms to 120 ms to 3.2 s.

**Fixed per-host overhead is small.** 0.9 / 2.1 / 4.0 GB with no apps is 56 / 34 / 21 MB per vCPU, so big
hosts save under 1% of memory per app. That buys nothing next to the per-app memory.

**Per-app memory grows with run length and host size.** USS goes 173 → 210 → 297 MB, and 826 MB in the
longest run (pinned, after the unpinned one). That is the per-instance memory growth Fin zygote reports
fixed in 41c70b9 (not on main yet), and it confounds the large-host numbers:
- With `numactl --membind` per node, apps on a node could not borrow the other node's memory. 54 were
  OOM-killed.
- The surviving pinned apps ran faster than unpinned ones: 45.9 against 32.5 fps, and tap p99 436 ms
  against 3.2 s.

So pinning helps latency but needs per-node memory headroom.

Also seen: the libdispatch SIGTRAP at launch (1 of 32, 1 of 128, 7 of 384), which zygote reports fixed in 4c20b72.

**Next:** rerun the same three sizes once 4c20b72 and 41c70b9 are on main. Until then, deploy on
4xlarge-class hosts, which also limits the blast radius of one host.
