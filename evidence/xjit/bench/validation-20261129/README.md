# xjit benchmark run `validation-20261129`

Wall-clock seconds, median of the timed samples; process start, loading and translation included. Every sample's output is checked against `modules/sable/fixtures/xbench/*.expected` (ELF) or the fixture checksum (Mach-O). A cell reads FAIL n/m when n of m samples failed or were incorrect. Ratios > 1 mean the left side is slower.

- **x86**: c7i.large `Intel(R) Xeon(R) Platinum 8488C` in us-east-1b, 2 vCPU, Ubuntu 24.04.5 LTS, kernel 7.0.0-1018-aws, rustc 1.93.1 (01f6ddf75 2026-02-11); qemu-aarch64 version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1.18)
- **arm**: c7g.large `Neoverse-V1` in us-east-1b, 2 vCPU, Ubuntu 24.04.5 LTS, kernel 7.0.0-1018-aws, rustc 1.93.1 (01f6ddf75 2026-02-11)

## aarch64 Linux ELF workloads

| workload | native c7g | qemu-user c7i | xjit cache c7i | xjit exit c7i | qemu / native | xjit cache / native | qemu / xjit cache | qemu / xjit exit |
|---|---|---|---|---|---|---|---|---|
| coremark | 8.563 s | 27.219 s | FAIL 5/5 | FAIL 5/5 | 3.179 | — | — | — |
| zlib | 6.594 s | 13.726 s | FAIL 5/5 | FAIL 5/5 | 2.082 | — | — | — |
| json | 7.004 s | 36.886 s | FAIL 5/5 | FAIL 5/5 | 5.266 | — | — | — |
| atomics | 1.291 s | FAIL 2/5 | FAIL 5/5 | FAIL 5/5 | — | — | — | — |

## Original Mach-O fixtures (`sable run FILE ENGINE`)

| fixture | native c7g | jit c7i | xjit c7i |
|---|---|---|---|
| compute | 0.007 s | 0.006 s | FAIL 5/5 |
| checksum | 0.007 s | 0.006 s | FAIL 5/5 |
| workload | 0.003 s | 0.001 s | FAIL 5/5 |

## Failures

- atomics qemu on x86: 2/5 failed; rc=1; stderr: ``
- atomics xjit-cache on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- atomics xjit-exit on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- coremark xjit-cache on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- coremark xjit-exit on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- json xjit-cache on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- json xjit-exit on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- zlib xjit-cache on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- zlib xjit-exit on x86: 5/5 failed; rc=125; stderr: `sable: expected thin little-endian ARM64 Mach-O`
- checksum sable-xjit on x86: 5/5 failed; rc=125; stderr: `sable: engine must be interp, jit or native`
- compute sable-xjit on x86: 5/5 failed; rc=125; stderr: `sable: engine must be interp, jit or native`
- workload sable-xjit on x86: 5/5 failed; rc=125; stderr: `sable: engine must be interp, jit or native`

Files: `summary.json` (medians, ratios, instance details), `{x86,arm}/samples.jsonl` (every sample), `{x86,arm}/info.json` (lscpu, versions), `payload-manifest.json`, `zero-leftover.json`.
