# xjit benchmark run `run1-dca4f1e`

Wall-clock seconds, median of the timed samples; process start, loading and translation included. Every sample's output is checked against `modules/sable/fixtures/xbench/*.expected` (ELF) or the fixture checksum (Mach-O). A cell reads FAIL n/m when n of m samples failed or were incorrect. Ratios > 1 mean the left side is slower.

- **x86**: c7i.large `Intel(R) Xeon(R) Platinum 8488C` in us-east-1b, 2 vCPU, Ubuntu 24.04.5 LTS, kernel 7.0.0-1018-aws, rustc 1.93.1 (01f6ddf75 2026-02-11); qemu-aarch64 version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1.18)
- **arm**: c7g.large `Neoverse-V1` in us-east-1b, 2 vCPU, Ubuntu 24.04.5 LTS, kernel 7.0.0-1018-aws, rustc 1.93.1 (01f6ddf75 2026-02-11)

## aarch64 Linux ELF workloads

| workload | native c7g | qemu-user c7i | xjit cache c7i | xjit exit c7i | qemu / native | xjit cache / native | qemu / xjit cache | qemu / xjit exit |
|---|---|---|---|---|---|---|---|---|
| coremark | 8.569 s | not run | not run | not run | — | — | — | — |
| zlib | 6.594 s | not run | not run | not run | — | — | — | — |
| json | 7.085 s | not run | not run | not run | — | — | — | — |
| atomics | 1.388 s | not run | not run | not run | — | — | — | — |

## Original Mach-O fixtures (`sable run FILE ENGINE`)

| fixture | native c7g | jit c7i | xjit c7i |
|---|---|---|---|
| compute | 0.007 s | not run | not run |
| checksum | 0.007 s | not run | not run |
| workload | 0.003 s | not run | not run |

Files: `summary.json` (medians, ratios, instance details), `{x86,arm}/samples.jsonl` (every sample), `{x86,arm}/info.json` (lscpu, versions), `payload-manifest.json`, `zero-leftover.json`.
