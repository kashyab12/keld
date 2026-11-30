# xjit benchmark evidence

Workloads: `modules/sable/fixtures/xbench/` (see its README), built by
`bash scripts/build-xjit-bench.sh`. Harness: `scripts/fleet/xjit-bench.py`.
`syscalls.txt` lists every syscall each workload makes natively (strace -f -c in linux/arm64).

## validation-20261129 (before `sable xjit` exists)

One c7i.large (Intel Xeon Platinum 8488C, us-east-1b) and one c7g.large (Graviton3 Neoverse-V1,
us-east-1b), Ubuntu 24.04.5, kernel 7.0.0-1018-aws, rustc 1.93.1, qemu-aarch64 8.2.2
(Ubuntu 1:8.2.2+ds-0ubuntu1.18). Five timed samples plus one warm-up per cell, in interleaved
random order. Wall-clock medians:

| workload | native c7g | qemu-user c7i | qemu / native |
|---|---|---|---|
| coremark (200k it) | 8.563 s | 27.219 s | 3.18x |
| zlib | 6.594 s | 13.726 s | 2.08x |
| json (cJSON) | 7.004 s | 36.886 s | 5.27x |
| atomics | 1.291 s | FAIL 2/5 (see below) | — |

`sable run FILE native` (c7g) and `sable run FILE jit` (c7i) passed every sample for the
compute/checksum/workload Mach-O fixtures, each in 1-7 ms. Every `sable xjit` and `sable run FILE xjit`
sample failed as expected (`expected thin little-endian ARM64 Mach-O` / `engine must be interp,
jit or native`) because the translator has not landed. Each failure is recorded and the run continued.
Full table: [validation-20261129/README.md](validation-20261129/README.md).

**qemu memory-ordering finding.** Under qemu-aarch64 8.2.2 on the x86-64 host, `atomics.elf` reported
the forbidden seq_cst store-buffer outcome (`r0 == r1 == 0`) once per 1,000,000 iterations in 3 of 6
runs (warm-up and timed samples 0 and 2). Every other result in those runs was correct (fetch_add, CAS
sum/max, mutex count, message passing). The same binary showed 0 violations in every native Graviton
run and every arm64 Docker check. This is consistent with (not yet proven to be) qemu TCG letting an `stlr` → `ldar` pair reorder
under x86 TSO, because it emits no full fence between them. A correct translator must report 0 here.

Zero leftover: `validation-20261129/zero-leftover.json` shows both instances `terminated` and 0
volumes, security groups and key pairs (elapsed 12.1 min). `failed-attempt-1-nat-subnet/` is the
first attempt. It picked a default subnet whose default route goes through a NAT gateway, so SSH
never connected and bootstrap timed out. Its teardown also verified zero leftovers. The harness
now picks only subnets routed to an internet gateway.

## Rerun once `sable xjit` exists

```sh
bash scripts/build-xjit-bench.sh                       # reproducible ELFs + native check
git commit ...                                         # the harness ships `git archive HEAD`
python3 scripts/fleet/xjit-bench.py run --output evidence/xjit/bench/<run-name>
```

The harness expects `sable xjit FILE.elf` (with `SABLE_XJIT_DISPATCH=cache|exit`) to run a static
aarch64 Linux ELF and pass its stdout through, and `sable run FILE.macho xjit` to select the
translator for Mach-O fixtures.
