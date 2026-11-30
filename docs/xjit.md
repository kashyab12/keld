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

## 5. Not done yet / what the real runtime on x86 still needs

- **Darwin personality on x86.** `src/darwin` runs guest code natively on
  arm64: seccomp-trapped `svc` with registers in the Linux arm64 signal frame
  (`trap::Frame`), thread entry through `trap::enter(GuestRegs)`, raw aarch64
  Linux syscall numbers in `sys.rs`, and the TPIDRRO rewrite. On x86 the same
  handlers can run from xjit's `Exit::Svc` with a `Frame` backed by `State`
  (registers are already in memory). Thread creation (`bsdthread_create`,
  workqueue) maps to `Jit::run` on new host threads, as the Linux runner does.
  `sys.rs` needs x86-64 numbers, and SIGUSR2 PC sampling must read `State.pc`.
  No guest instruction rewriting is needed: `mrs TPIDRRO_EL0` reads
  `State.tpidrro`.
- **Precise guest faults.** A bad guest access is a host SIGSEGV. Delivering it
  to the guest needs a host-PC → guest-PC side table.
- **Code invalidation.** Translations are never discarded. Unmapping or
  remapping guest code (dlclose, JITs) needs page-granular invalidation.
- **Throughput.** Call-heavy code pays block-local loads and stores at every
  `bl`/`ret`; a return-address predictor and cross-block register passing are
  the next levers.
- AVX2 paths, FCMLA/FMLAL, SHA, native CRC32C, `UCVTF` 64-bit and the FP16
  arithmetic forms run through the helper or are missing.
