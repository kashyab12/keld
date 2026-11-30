# xjit benchmark run `final-fd77332`

Wall-clock seconds, median of the timed samples; process start, loading and translation included. Every sample's output is checked against `modules/sable/fixtures/xbench/*.expected` (ELF) or the fixture checksum (Mach-O). A cell reads FAIL n/m when n of m samples failed or were incorrect. Ratios > 1 mean the left side is slower.

- **x86**: c7i.large `Intel(R) Xeon(R) Platinum 8488C` in us-east-1b, 2 vCPU, Ubuntu 24.04.5 LTS, kernel 7.0.0-1018-aws, rustc 1.93.1 (01f6ddf75 2026-02-11); qemu-aarch64 version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1.18)
- **arm**: c7g.large `Neoverse-V1` in us-east-1b, 2 vCPU, Ubuntu 24.04.5 LTS, kernel 7.0.0-1018-aws, rustc 1.93.1 (01f6ddf75 2026-02-11)

## aarch64 Linux ELF workloads

| workload | native c7g | qemu-user c7i | xjit cache c7i | xjit exit c7i | qemu / native | xjit cache / native | qemu / xjit cache | qemu / xjit exit |
|---|---|---|---|---|---|---|---|---|
| coremark | 8.563 s | 29.252 s | 13.302 s | 65.670 s | 3.416 | 1.554 | 2.199 | 0.445 |
| zlib | 6.594 s | 14.713 s | 8.631 s | 36.329 s | 2.231 | 1.309 | 1.705 | 0.405 |
| json | 7.043 s | 40.055 s | 13.442 s | 69.500 s | 5.688 | 1.909 | 2.980 | 0.576 |
| atomics | 1.296 s | FAIL 2/5 | 0.998 s | 2.589 s | — | 0.770 | — | — |

## Original Mach-O fixtures (`sable run FILE ENGINE`)

| fixture | native c7g | jit c7i | xjit c7i |
|---|---|---|---|
| compute | 0.007 s | 0.007 s | FAIL 5/5 |
| checksum | 0.007 s | 0.007 s | 0.011 s |
| workload | 0.003 s | 0.002 s | 0.001 s |

## Failures

- atomics qemu on x86: 2/5 failed; rc=1; stderr: ``
- compute sable-xjit on x86: 5/5 failed; rc=0; stderr: ``

Files: `summary.json` (medians, ratios, instance details), `{x86,arm}/samples.jsonl` (every sample), `{x86,arm}/info.json` (lscpu, versions), `payload-manifest.json`, `zero-leftover.json`.
