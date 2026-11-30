# xjit benchmark workloads

Four static aarch64 Linux ELF workloads for comparing Sable's ARM64->x86-64
translator (`sable xjit FILE.elf`) with qemu-aarch64 user mode on x86-64 and with
native Graviton. The drivers here (`*-bench.c`) are original and MIT licensed.
Upstream code is fetched at pinned versions with sha256 checks by
`scripts/build-xjit-bench.sh` and is never vendored:

| workload | upstream | licence | what it does |
|---|---|---|---|
| `coremark.elf` | eembc/coremark @ `1f483d5b` | Apache-2.0 plus the EEMBC acceptable use agreement (not vendored for that reason) | performance run, 200000 iterations (seeds 0,0,0x66 via `SEED_VOLATILE`), CRC self-validation |
| `zlib.elf` | zlib 1.3.1 | zlib | 24 rounds of 4 MiB generated text: `compress2` at levels 1-9, `uncompress`, compare, adler32/crc32 |
| `json.elf` | cJSON 1.7.19 | MIT | 100 rounds: generate 6000-record JSON (~1 MB), parse, hash the tree, mutate, print (formatted/unformatted), reparse |
| `atomics.elf` | — | — | 4 pthreads: relaxed `fetch_add`, acq_rel CAS-add and CAS-max loops, mutex counter; seq_cst store-buffer (Dekker) litmus x1e6 and release/acquire message-passing litmus; forbidden outcomes are counted and must be 0 |

All builds use Alpine 3.21 clang 19.1.4, lld, musl 1.2.5: `-O2 -static`, no
build id, path prefix mapped. Two builds produce identical bytes.

```sh
bash scripts/build-xjit-bench.sh            # fetch, verify, build, run natively in linux/arm64, compare
bash scripts/build-xjit-bench.sh --strace   # also rewrite evidence/xjit/bench/syscalls.txt
SABLE_XBENCH_RECORD=1 bash scripts/build-xjit-bench.sh   # re-record *.expected (only after a deliberate change)
```

On a Mac the build and check run in a linux/arm64 container, which is only
used for correctness and never for timing. `SABLE_XBENCH_IN_HOST=1` builds on an
aarch64 Alpine host.

`*.expected` hold the timing-independent output. Everything the drivers print is
deterministic. CoreMark's output is filtered by `coremark.keep`, which keeps
the size, iterations, compiler and CRC lines plus any `ERROR! ... crc` line. Its
final verdict line is dropped, because CoreMark reports "Errors detected" for any
run shorter than 10 s even when every CRC matches.

Syscalls used natively (strace -f -c, `evidence/xjit/bench/syscalls.txt`):
`brk ioctl(TIOCGWINSZ) mmap munmap set_tid_address writev`, plus `clone futex
mprotect rt_sigprocmask sched_yield` for `atomics.elf`. There is no file I/O, and
`json.elf` preallocates its buffers so musl never calls `mremap`.

The EC2 run is `python3 scripts/fleet/xjit-bench.py run` (see its docstring).
