# xjit: ARM64 → x86-64 translation for real framework code

`modules/sable/src/xjit/` translates guest ARM64 to x86-64 at run time, so the
same arm64 code Sable runs natively on Graviton can run on x86 servers. It
covers the full integer ISA, LSE atomics and exclusives, acquire/release, all
AdvSIMD data-processing groups, scalar FP including FP16, structure
loads/stores, AES and CRC32. Unicorn (`scripts/oracle.py`,
`scripts/xjit-oracle.py`) checks it on full CPU, V and FPSR state, memory, PC
and instruction count.

```sh
sable xjit prog.elf [args]           # static aarch64 Linux ELF (threads, futex, mmap)
sable run fixture.macho xjit         # freestanding Mach-O fixtures
SABLE_XJIT_DISPATCH=exit|cache       # reference (unchained) or production dispatch
SABLE_XJIT_STATS=1 / SABLE_XJIT_HELPER_STATS=1 / SABLE_XJIT_DUMP=dir   # diagnostics
SABLE_XJIT_PERFMAP=1                 # /tmp/perf-PID.map: host code -> guest PC
sable sim ...                        # Apple's iOS runtime on x86_64 (section 5)
```

## 1. What the frameworks use (measured)

Full data: [evidence/xjit/coverage.md](../evidence/xjit/coverage.md) (static
counts over all 1,789 images, 435.9 M instructions, of the iOS 27.2 simulator
shared cache; dynamic perf samples of Foundation tools and the UIKit/SwiftUI
apps running natively under Sable). `scripts/xjit-coverage.py` reproduces it.

- 34 classes cover 95.4% of static and 99.3% of dynamic instructions: integer
  ALU, GPR loads/stores (immediate, register offset, pairs), the six branch
  kinds, `cmp/tst/adds` + `b.cond`, `ldr/stp q`, `mrs TPIDRRO_EL0`.
- `bl` is 13.6% and register `mov` 15.0% of static code. Blocks are short:
  4.05 instructions per control-flow instruction (9.6 not counting calls).
- 92.9% of flag setters are followed directly by their consumer; 0.44% reach
  the block end unread.
- Atomics are LSE (560k instructions, mostly `ldaddal`) rather than
  exclusives (346); `stlr` 432k, `ldapr` 77k, `ldar` 39k.
- No pointer authentication: the simulator cache is arm64, not arm64e
  (44 hint-space PAC/BTI instructions in 436 M).
- AdvSIMD arithmetic is 0.97% and scalar FP 0.63%, concentrated in
  CoreGraphics and QuartzCore. q-register loads/stores (1.4%) and `mov.16b`
  matter more than any SIMD arithmetic family.
- Rare: FP16 arithmetic (0.01%), dotprod, AES/SHA, CRC32, MTE, and SVE/SME
  (502 static, chosen at run time by `libsystem_platform` feature checks).

Priority used: tier 1 = integer core, memory, branches, flags, TPIDRRO; tier 2 =
csel family, traps, SIMD moves and FP loads/stores, memory ordering and LSE,
mul/div/bitfield, scalar FP, the common AdvSIMD families; tier 3 = exclusives,
CASP, structure loads, FP16, system registers, crypto, CRC, dotprod.

## 2. Architecture decision

**Build our own translator in Rust**, with no dependencies, rather than adopt an
existing one:

| option | licence | why not |
|---|---|---|
| QEMU TCG (qemu-user) | GPL-2.0 | incompatible with shipping Sable as MIT; it is also the speed baseline to beat |
| Unicorn | GPL-2.0 (QEMU) | same; kept only as the test oracle |
| FEX-Emu, Box64 | MIT | translate x86 → ARM64, the opposite direction |
| Dynarmic | 0BSD | ARM → x86 JIT, but A64 frontend is ARMv8.0 (no LSE, which the frameworks use everywhere, no RCpc); C++ with boost/fmt/xbyak/zydis/mcl dependencies; upstream archived after yuzu (2024); its callback memory model and single global monitor do not fit real host threads and the Darwin personality |
| Remill / LLVM lifting | Apache-2.0 | static lifting with an LLVM dependency; no dynamic code |
| Rosetta | proprietary | macOS only |

Design (borrowing proven ideas: Rosetta's flag trick, QEMU's chaining, a
FEX/Box64-style fixed register map):

- **Dynamic block translation** into one code cache shared by all guest
  threads. The cache is a memfd mapped twice (RW and RX), so nothing is ever
  writable and executable at once. Blocks are translated on first entry. In
  production mode they are superblocks: conditional branches are side exits
  and translation continues along the fall-through.
- **Registers.** SP, X0 and X1 are pinned in RBX/RSI/R14 (plus X30 in R15
  when guest addresses are host addresses). A two-pass allocator gives each
  block's six most-used other guest registers host registers: they are loaded
  at entry (only those read before written), written back at exits and helper
  calls (only those written so far), and kept live across self-loops. Side
  exits write back in their out-of-line stub, off the fall-through path.
- **NZCV in x86 form.** `LAHF`/`SETO` image with carry stored inverted, so
  every A64 condition is a single `Jcc`/`CMOVcc`; `SUBS`→`SUB`, `ADDS`→`ADD;CMC`,
  `ANDS`→`AND;STC`, `ADC`/`SBC`→`CMC;ADC` / `SBB`. A consumer after its producer
  uses the live host flags. Dead stores are removed by in-block liveness. For
  `setter; b.cond` the store is deferred: side exits save it in their stub,
  and chaining skips it for successors that don't read NZCV first (decided
  when the jump is linked).
- **Direct chaining** by patching aligned `JMP/Jcc rel32` (atomic for
  concurrent threads). **Indirect branches and returns** use a per-thread
  4096-entry inline table (`ldr`/`ret` target → host code, ~8 x86 instructions
  on a hit).
- **Memory.** Flat: host address = guest address (identity mode, used by the
  Linux runner and intended for the Darwin personality) or + a base register
  (oracle harness).
- **Memory ordering** under x86 TSO: plain loads give `LDAR`/`LDAPR`. `STLR` is
  `XCHG`, a store with a full barrier, so `STLR`→`LDAR` keeps RCsc. `DMB` with
  a store→load component is `MFENCE`; `ISHLD`/`ISHST` need nothing. LSE:
  `LDADD`→`LOCK XADD`, `SWP`→`XCHG`, `CAS`→`LOCK CMPXCHG`, other ops
  `CMPXCHG` loops, `CASP`→`CMPXCHG16B`. Exclusives use a per-thread monitor
  (address, size, value) with STXR as `LOCK CMPXCHG` against the loaded value.
- **FP/SIMD.** Native SSE4.1 (+FMA3 when present) for moves, `MOVI`/`DUP`/
  `INS`/`UMOV`, vector logic, add/sub/compare/multiply, saturating add/sub (with
  QC), scalar and vector `FADD/FSUB/FMUL/FDIV`, `FSQRT`, FMA, `FCMP`, `FCSEL`,
  conversions and `FRINTM/P/Z`. FPSR flags come from MXCSR. A result that is
  NaN, an out-of-range conversion, or a value at or below the minimum normal
  (Arm detects tininess before rounding, x86 after) re-runs in the exact
  helper.
- **Everything else** calls `interp::xjit_helper`, a complete reference
  interpreter over the same state, using bit-exact soft-float
  (`fp/soft.rs`, extended with FP16 and nearest/away rounding).

## 3. Correctness (Unicorn 2.1.4)

| corpus | cases | engines | result |
|---|---:|---|---|
| `scripts/oracle.py` (integer, flags, every condition × NZCV, logical masks, CCMP/CSEL, TBZ, all UBFM/SBFM immediates, memory modes, FP subset with IEEE edges) | 47,936 | `xjit` (chained, counted), `xjit-exit` (unchained), `xjit-id` (identity map), `xjit-interp` (helper only), `xjit-perf` (production: superblocks, no counting) | all equal |
| `scripts/xjit-oracle.py` (CPU model `max`): every AdvSIMD group, scalar FP/FP16, conversions, structure loads/stores (single and post-index), LSE, CAS/CASP, exclusives, LDAR/STLR/LDAPR/STLUR, ADC/SBC, CCMP, CSEL, bitfield, dp1/2/3, CRC32, TPIDR/NZCV, flag-fusion and deferred-flag sequences | 9,144 | same | all equal except 1 (below); 33 deliberately unimplemented encodings fail as Undefined |

Known gaps and reference errors, all recorded in the scripts:
- Unimplemented: FCMLA/FCADD (FEAT_FCMA) and FMLAL/FMLSL (FEAT_FHM). They fail
  as an explicit undefined instruction, never silently.
- One FCVTXN (round-to-odd) input differs from Unicorn in UFC.
- Unicorn bugs worked around: narrow LDSMAX/LDSMIN compare unsigned (the
  corpus uses 64-bit forms), and `abs` on .4h lanes returns NOT(x) for some
  inputs. The script overrides that case with an independent Python model; the
  model agrees with xjit.
- Memory ordering under real threads: `atomics.elf` (4 threads: fetch_add,
  CAS sum/max, a mutex, 1M-iteration seq_cst store-buffer litmus, release/acquire
  message passing) shows 0 violations on c7i. qemu-user 8.2.2 shows the forbidden
  store-buffer outcome.

## 4. Benchmarks (EC2)

Run `final-fd77332` ([evidence/xjit/bench/final-fd77332](../evidence/xjit/bench/final-fd77332/README.md),
`scripts/fleet/xjit-bench.py`). c7i.large (Xeon Platinum 8488C) and c7g.large
(Graviton3 Neoverse-V1), both us-east-1b, Ubuntu 24.04.5, kernel 7.0.0-1018-aws,
qemu-aarch64 8.2.2. Medians of 5 timed samples plus a warm-up, interleaved; wall
time includes start and translation; every output checked. Zero leftovers verified.

| workload | native c7g | qemu-user c7i | **xjit c7i** | xjit (unchained) | qemu / xjit (target ≥ 2) | xjit / native (target ≤ 3–5) |
|---|---:|---:|---:|---:|---:|---:|
| CoreMark 200k it | 8.56 s | 29.25 s | **13.30 s** | 65.67 s | **2.20** ✓ | **1.55** ✓ |
| zlib 1.3.1 deflate+inflate | 6.59 s | 14.71 s | **8.63 s** | 36.33 s | **1.70** ✗ | **1.31** ✓ |
| JSON (cJSON) | 7.04 s | 40.06 s | **13.44 s** | 69.50 s | **2.98** ✓ | **1.91** ✓ |
| atomics, 4 threads + litmus | 1.30 s | FAIL 2/5 (forbidden SB outcome) | **1.00 s**, 0 violations | 2.59 s | — | 0.77 ✓ |

xjit is within 1.3–1.9x of native Graviton on every workload. It is ≥ 2x
qemu-user on CoreMark and JSON but 1.70x on zlib. qemu is itself only 2.2x
slower than native on zlib, so 2x qemu would need xjit within 1.1x of native
there. Mach-O fixtures: checksum and workload match `jit` (compute matched too,
but the harness read its result from a summary line the xjit path printed only
after this run). The first run, `run1-dca4f1e`, is partial: it was stopped
because unchained mode then took over 300 s per sample.

Progress on the same c7i dev box, qemu at 31.0/15.6/42.0 s:
coremark 21.0 → 14.1 s, zlib 12.4 → 9.2 s, json 18.5 → 13.9 s, from block-local
register allocation, native RBIT/MRS FPCR/saturating SIMD, deferred flags,
superblocks with out-of-line side-exit write-back, and direct LEA/CMP/CSEL forms.

## 5. The Darwin personality on xjit (`sable sim` on x86_64)

`sable sim` runs Apple's real iOS runtime on x86_64 Linux through xjit, with
no guest rewriting and no macOS files at build time. The darwin layer stays
engine-agnostic: one trap interface, two backings.

- **Trap seam.** `darwin/trap.rs` (arm64: seccomp-trapped `svc`, registers in
  the signal frame) and `darwin/trap_xjit.rs` (x86_64) export the same API:
  `GuestRegs`, `Frame` (x/sp/pc/pstate/carry/fault address), `enter`,
  `install_handlers`, `install_altstack`, `after_fork`, `code_changed`. On
  x86 every guest thread loops in `Jit::run`; `svc #0x80` returns
  `Exit::Svc` and goes to the same `dispatch` with a `Frame` over xjit's
  `State`. `mrs TPIDRRO_EL0` reads `State::tpidrro` (the TSD) in the
  translator. `darwin/sys.rs` has a `nr` module per host arch, and an x86
  `stat` layout conversion.
- **Signals.** Thread sampling (SIGUSR2), SIGPROF and the watchdog snapshot
  guest registers from the host context. A signal in translated code takes
  the guest PC from the block's host→guest PC table and the pinned registers
  from the ucontext.
- **Precise faults.** Each block records (host offset, guest PC, live-register
  mask) per memory instruction. `Jit::guest_pc(rip)` finds the exact guest
  instruction of a faulting host PC.
- **Top-byte ignore.** Arm64 EL0 ignores pointer tag bytes (Swift, ObjC),
  but x86-64 raises #GP for non-canonical addresses. A GPF (`si_code` 128) in
  translated code re-runs that one instruction in the interpreter, which
  strips the tag, and resumes after it (`xjit::tbi_fixup`). The oracle installs
  the same handler; `scripts/xjit-oracle.py --self-check xjit-interp` covers
  tagged loads, stores and pairs, which Unicorn does not model.
- **Code invalidation.** Unmapping or re-mapping guest code calls
  `code_changed`. Blocks overlapping the range (ordered by-PC index) have
  their entry NOP patched into a jump to a dead stub, and an epoch clears
  every thread's indirect table. A forked child gets a private copy of the
  code cache (`privatize`).
- **Return-address prediction.** `BL`/`BLR` push the guest return address on
  a per-thread shadow stack and use a host `CALL`. `RET` compares and returns
  directly on a match, otherwise it takes the indirect table (`SABLE_XJIT_RAS=0`
  disables it). zlib was not re-measured against qemu-user after this change.

### Real runtime on c7i (2026-11-30)

`scripts/lab/lab.py bar x86`, c7i.4xlarge (Xeon Platinum 8488C, 16 vCPUs),
iOS runtime 24B8117, iPhone 18 Pro device type. Full numbers:
[evidence/lab/2026-11-30-x86.md](../evidence/lab/2026-11-30-x86.md).

- Milestone-1 tools produce output identical to the Simulator. UIKitTemplate
  and SandboxDemo render pixels equal to Graviton's (UIKitTemplate 100%,
  SandboxDemo 99.78% identical to the real Simulator, the same as native).
- Two fixes found by profiling on the box:
  1. `mk_timer` spawned a host thread per arm (about 165/s under a display
     link); the mmap/munmap churn turned into TLB shootdowns that took 65% of
     the CPU. One timer thread now serves all timers. This also helps arm64.
  2. CoreAnimation's software compositing ran every integer vector op through
     the helper. Native SSE4.1 forms for shift-immediate, three-different,
     pairwise-long, MLA/MLS, XTN/SQXTUN/SQXTN and UZP/ZIP/TRN
     (`translate/int_native.rs`) raised UIKitTemplate's full-screen animation
     from 1.7 to 36 fps.

| metric (N=1) | target | x86 c7i.4xlarge, xjit (3af634e) | arm64 c8g.4xlarge, native (main c7f9b60) | before the two fixes (x86, 2a2ab56) |
|---|---|---:|---:|---:|
| SandboxDemo cold / warm launch | < 1 s / < 300 ms | 9.24 / 3.89 s | 4.29 / 0.73 s | 10.35 / 4.75 s |
| UIKitTemplate cold / warm launch | < 1 s / < 300 ms | 5.41 / 1.43 s | 3.15 / 0.43 s | 5.41 / 1.58 s |
| SandboxDemo animation small / full | >= 60 fps | 57.0 / 2.4 fps | 59.6 / 55.4 fps | 52.8 / 0.7 fps |
| UIKitTemplate animation small / full | >= 60 fps | 58.6 / 36.1 fps | 59.6 / 59.7 fps | 58.6 / 1.6 fps |
| SandboxDemo under 30 taps/s | >= 60 fps | 7.7 fps | 30.1 fps | 4.0 fps |
| SandboxDemo tap → frame p50 / p99 | p99 < 16 ms | 16.5 / 147 ms | 27.6 / 52.6 ms | 32.2 / 190 ms |
| Density, max N at 30 fps (small animation + taps) | - | 4 | 16 (also 16 at 60 fps) | 0 |

The bar is not met on x86 yet. Launch is 2.2–5.3x native and the
full-screen SandboxDemo kernel is far off (section 6). Where the hot code is
translated natively (UIKitTemplate full-screen), xjit reaches 36 fps against
native's 60, about 1.65x.

### Second round on a clean c7i (2026-11-30)

`lab bar --clean --name xjit x86`: the same instance type, a clean volume, and
commit a96ce15 (rewritten in history as d5952f3 with an identical tree).
Full numbers: [evidence/lab/2026-11-30-x86-clean-xjit-c7i.4xlarge-round2.md](../evidence/lab/2026-11-30-x86-clean-xjit-c7i.4xlarge-round2.md).

- **More native forms.** First the FP vector shading forms
  (`translate/fpv_native.rs`): FMLA/FMLS vector and by element (FMA3), FMUL by
  element, FCMxx register and #0, FRINT*, FCVTZS/FCVTZU vector, DC ZVA. Then,
  from the next helper histogram: scalar UCVTF/FCVTZU/FCVTN/P/M and
  fixed-point FCVTZS, FMIN/FMAX(NM), SSHL/USHL (AVX2), SQRDMULH, EXT, MIN/MAX,
  REV64, and single-lane LD1/ST1. Float-to-int forms check the input's range
  on its bits before converting, so x86 never raises a flag Arm would not.
- **Soft-float rounding.** The helper's soft-float always rounded to
  nearest-even and ignored FPCR.RMode. The new FP cases vary FPCR and caught
  it. Rounding, overflow and exact-zero signs now follow the mode.
- **Traces** follow backward conditional branches, so a loop spread over two
  blocks becomes one self-looping block.
- **A write-through V register cache** (xmm8–15) removes the reloads of
  just-stored vector registers.
- `sable xjit FILE.elf` had stopped working after the product CLI merge; it is
  routed to the engine again.

| metric (N=1) | target | x86 c7i, xjit (a96ce15) | x86 c7i, first round (3af634e) | arm64 c8g native (c7f9b60) |
|---|---|---:|---:|---:|
| SandboxDemo cold / warm launch | < 1 s / < 300 ms | 3.82 / 3.16 s | 9.24 / 3.89 s | 4.29 / 0.73 s |
| UIKitTemplate cold / warm launch | < 1 s / < 300 ms | 1.96 / 1.36 s | 5.41 / 1.43 s | 3.15 / 0.43 s |
| SandboxDemo animation small / full | >= 60 fps | 58.8 / 13.2 fps | 57.0 / 2.4 fps | 59.6 / 55.4 fps |
| UIKitTemplate animation small / full | >= 60 fps | 58.8 / 43.4 fps | 58.6 / 36.1 fps | 59.6 / 59.7 fps |
| SandboxDemo under 30 taps/s | >= 60 fps | 24.1 fps | 7.7 fps | 30.1 fps |
| SandboxDemo tap → frame p50 / p99 | p99 < 16 ms | 12.4 / 122 ms | 16.5 / 147 ms | 27.6 / 52.6 ms |
| Density, max N at 30 / 60 fps | - | 16 / 0 | 4 / 0 | 16 / 16 |
| SandboxDemo private memory (USS at max N) | < 100 MB | 152 MB | 140 MB | 81.6 MB |

The two rounds ran on different boxes with different data volumes, so cold
launch (page cache dropped, runtime read from EBS) is not comparable between
them; warm launch is. Translated code takes about 12 MB more per SandboxDemo
instance than in the first round.

Open-source workloads on the same box (qemu-aarch64 8.2.2, `taskset -c 3`,
medians, every output checked):

| workload | qemu-user | xjit | qemu / xjit (target >= 2) |
|---|---:|---:|---:|
| zlib 1.3.1 | 13.77 s | 8.03 s | 1.71 |
| CoreMark 200k | 27.27 s | 11.85 s | 2.30 |
| JSON (cJSON) | 36.87 s | 13.19 s | 2.80 |
| atomics + litmus (4 threads, unpinned) | wrong result 3/3 | 6.23 s, correct | - |

zlib did not move with the return-address predictor or traces: 99% of its
time is translated code in `longest_match`, a chain of dependent loads over
about 12 guest registers. x86 has 6 block-allocatable registers after the
pinned and scratch ones, so the rest stay in State and each access adds
store-forwarding latency to the chain.

### Third round (2026-11-30)

`lab bar --clean --name xjit x86` on a c7i.4xlarge cloned from snapshot
snap-0bf1ddaf1f6d89462. Full numbers: [evidence/lab/2026-11-30-x86-clean-xjit-c7i.4xlarge.md](../evidence/lab/2026-11-30-x86-clean-xjit-c7i.4xlarge.md).

- **V registers in xmm16–31 (AVX-512VL).** The most used guest V registers of
  a block stay in xmm16–31 across the trace and are stored only at exits,
  side-exit stubs and helper calls (EVEX moves to the emitters' scratch
  xmm0–5).
  - Vector data processing and scalar FP are register resident: their
    emitters reach V only through `vload`/`vload_lo`/`vsrc`/`vstore`/`sload`,
    and an assertion catches any direct State access there.
  - Other V-touching instructions write back and reload only their operand
    registers. The reload runs at the start of the next instruction, so a
    tagged-pointer retry (which resumes there) reloads too.
  - Without AVX-512 (or with `SABLE_XJIT_VREGS=0`) the write-through cache
    from round 2 is used.
  - Result: UIKitTemplate's compositing loop (about 55 vector ops per 8
    pixels) now runs at 60 fps full screen.
- **Persistent translation cache, phase 1.** Every translated block is
  appended to a per-process journal under
  `$SABLE_SIM_CACHE/xjit/<fingerprint>`; the fingerprint covers the sable
  binary, CPU features and options. A later process, or a fork, uses a stored
  block only where guest memory still holds every word it was made from: its
  own words before trace inversion, and the words the flag-liveness scan
  read. The block is then relocated (exit/entry jumps, self addresses, the
  helper address). Journals are mapped read-only, so instances share them
  through the page cache. `SABLE_XJIT_CACHE=0` turns it off.
- Loop-weighted register ranking, NZCV liveness at CBZ/TBZ side exits (the
  target is scanned within the branch's page) and across FP ops, and cheaper
  translation (the get-after-put peephole scanned every label).

Launch to first frame (`scripts/launch-bench.py`, 3 runs, medians, same box):

| | UIKitTemplate | SandboxDemo | arm64 c8g native |
|---|---:|---:|---:|
| plain launch, no translation cache | 1.45 s | 3.50 s | 0.37 / 0.59 s |
| plain launch, translation cache warm | 0.97 s | 2.43 s | |
| plain launch, page cache dropped, translation cache off / on | – / 1.97 s | 4.23 / 4.08 s | 3.15 / 4.29 s (page cache dropped) |
| forked from a parked template, no cache | 0.87 s | 2.81 s | 0.097 / 0.27 s |
| forked from a parked template, cache warm | 0.38 s | 1.73 s | |

The zygote template covers about 40% (the work before `main`); translated
code after `main` was still translated in every child until the cache. With
the cache, translation is gone from a launch profile. What remains is running
guest code (53%) and the FP16 conversions and arithmetic still done in the
helper (about 15%).

Bar suite (`lab bar`, commit 565a83f, the same tree as 4cc44d4), compared with
round 2 and native:

| metric (N=1) | target | x86 round 3 | x86 round 2 | arm64 c8g native |
|---|---|---:|---:|---:|
| SandboxDemo cold / warm launch | < 1 s / < 300 ms | 3.93 / 2.43 s | 3.82 / 3.16 s | 4.29 / 0.73 s |
| UIKitTemplate cold / warm launch | < 1 s / < 300 ms | 2.00 / 0.98 s | 1.96 / 1.36 s | 3.15 / 0.43 s |
| SandboxDemo animation small / full | >= 60 fps | 58.6 / 14.2 fps | 58.8 / 13.2 fps | 59.6 / 55.4 fps |
| UIKitTemplate animation small / full | >= 60 fps | 58.6 / 63.2 fps | 58.8 / 43.4 fps | 59.6 / 59.7 fps |
| SandboxDemo under 30 taps/s | >= 60 fps | 21.7 fps | 24.1 fps | 30.1 fps |
| SandboxDemo tap → frame p50 / p99 | p99 < 16 ms | 15.3 / 165 ms | 12.4 / 122 ms | 27.6 / 52.6 ms |
| Density, max N at 30 / 60 fps | - | 16 / 0 | 16 / 0 | 16 / 16 |
| SandboxDemo private memory (USS at max N) | < 100 MB | 153 MB | 152 MB | 82 MB |

Cold launches differ by box: this round's box measured SandboxDemo cold at
4.23 s with the translation cache off. Continuous taps and tap p99 came out worse
than round 2 in this single run (quick runs on the same box earlier this
round gave 25–26 fps and p99 114–131 ms); not investigated yet. RSS/USS at N=1 include the mapped journals (shared page
cache); private dirty memory is unchanged at about 148 MB.

## 6. Not done yet

- **SandboxDemo full screen (about 13 fps vs 55 native).** The time is
  spread out:
  - per-pixel scalar-FP colour kernels, about 40% in the top two blocks;
  - our own libsystem `memset`/`memmove`, 15%;
  - a long tail of blocks.

  Each guest FP op costs 3–5 x86 instructions plus NaN/tininess checks. The
  next levers: a host fast path for libsystem's memory routines (our own
  code), cheaper FP checks, and native FP16 (F16C).
- **Translation cache, phase 2 (density).** Code pages mapped from the cache
  file, shared by every instance: a fixed code-region address, helpers and
  trampolines reached through a per-process table (`call [rip+slot]`), and
  chains between cached blocks resolved when the file is written. Phase 1
  copies each block into the process's own code cache.
- **zlib below 2x qemu (1.71x).** Its hot loop's temporaries already get the
  6 allocatable registers, and the loop invariants left in memory are cheap
  independent loads. Weighted ranking moved it by about 1%, and computing ALU
  results straight into destination registers made it 3% slower (A/B on one
  box), so that change was dropped. The remaining gap needs more host
  registers: allocating the pinned X0/X1/SP/X30 per block, with
  signal/retry snapshots taught the per-block mapping.
- FCMLA/FMLAL, native CRC32C, 64-bit SQRDMULH and FP16 arithmetic forms still
  go through the helper or are missing. `SABLE_XJIT_HELPER_STATS=1` lists the
  hot encodings, and `scripts/lab/xjit_prof.py` profiles an app by guest
  block on a lab box.
