# ARM64 instruction coverage of the real iOS Simulator runtime (for the xjit translator)

What the ARM64->x86-64 translator has to handle first, measured on the iOS 27.2
simulator runtime (24B8117) installed on this Mac. Only counts and mnemonics
are recorded here; no Apple bytes or listings.

- **Static**: every instruction in `__TEXT,__text` of all 1789 images of
  `dyld_sim_shared_cache_arm64` (+ `.01`): 435.9 M instructions (30 images have
  no `__text`). Also `RuntimeRoot/usr/lib/dyld_sim` and the arm64 slices of the
  macOS host `libsystem_{kernel,platform,pthread}.dylib` that dyld_sim loads
  (in the sim cache those three have an empty `__text`). Disassembled with
  Xcode's `llvm-objdump` (Apple LLVM 21), `--mattr=+all`.
  JSON: [coverage-static.json](coverage-static.json).
- **Dynamic**: 138 494 user-mode PC samples (`perf record -e cpu-clock -F 20000
  --all-user`, privileged linux/arm64 OrbStack container, Sable native) over
  5x `foundation_tool`, 5x `runloop_tool`, and 25 s each of UIKitTemplate and
  SandboxDemo (SwiftUI). 86 646 samples (62.6%) were in guest code; the rest
  were in Sable itself (36.6%, kernel emulation) and the Linux libc. Guest PCs
  were mapped through perf's mmap events to file offsets, the word read from
  the same file on the Mac, and classified with the same classifier.
  JSON: [coverage-dynamic.json](coverage-dynamic.json).

Reproduce:

```sh
python3 scripts/xjit-coverage.py --all          # -> evidence/xjit/coverage-static.json (~7 min, 14 cores)
sh scripts/xjit-coverage-dynamic.sh             # -> evidence/xjit/coverage-dynamic.json (Docker, ~5 min)
python3 scripts/xjit-coverage-report.py evidence/xjit/coverage-static.json evidence/xjit/coverage-dynamic.json
```

`scripts/xjit_dyldcache.py` reads the cache (header, mappings of every
subcache, image list, LC_SEGMENT_64 sections); `scripts/xjit_classify.py` is
the classifier. Each `__text` is wrapped into an arm64 object with `.incbin`
in a scratch directory, then deleted.

## Findings

1. **The translator's first tier is small.** 34 classes (integer ALU
   imm/reg/mov, pc-relative `adrp`/`adr`, the GPR load/store forms, the six
   branch kinds, `cmp`/`tst`/`adds`, `b.cond`, `ldr q`/`ldp q`, `mrs TPIDRRO_EL0`)
   cover 95.4% of static instructions and 99.3% of dynamic guest samples.
   Adding `csel`/`cset`, the rest of FP-register loads/stores, `brk`,
   `mov.16b`/`movi`, `ldar`/`stlr`/`ldapr`, LSE `ld<op>`/`cas`/`swp`,
   multiply/divide, bitfield ops and scalar double FP gets past 99% static.
2. **Calls everywhere.** `bl` is 13.6% of all static instructions and `mov`
   between registers 15.0% (ObjC/Swift argument shuffling). Basic blocks are
   short: **4.05 instructions per control-flow instruction** counting calls,
   **9.59** counting only jumps/returns/traps (whole cache; per image 3.4-5.3 /
   5.2-13.3). Blocks should continue across `bl` (return-address
   prediction or call/return chaining matters more than block size).
3. **Flags are almost always consumed immediately.** 92.9% of integer flag
   setters (88.2% of `fcmp`) are directly followed by their consumer, 99.5% are
   consumed inside the block, 0.44% reach the block end unread, and 0.09% are
   overwritten unread. Fusing `cmp/tst/subs + b.cond/csel/cset` into one host
   `cmp + jcc/cmovcc/setcc` covers nearly all of it; lazy flags are only needed
   for the rare escaping case. `ccmp` is 0.10% and `adc`/`sbc` are negligible.
4. **Atomics are LSE, not exclusives.** 559 897 LSE instructions (`ld<op>`
   509 742, mostly `ldaddal`/`ldadd` refcounts; `cas*` 44 040; `swp*` 5 636;
   `casp` 479) against 346 exclusives (`libobjc`, a few in `libdispatch` and
   the host libs). Acquire/release: `stlr` 432 198, `ldapr` 77 290, `ldar`
   39 178. Barriers: `dmb ish` 21 832, `dmb ishst` 7 933, `dmb ishld` 5 916,
   `isb` 215. On x86-64 the LSE ops map to `lock xadd`/`lock cmpxchg`/`xchg`;
   `ldar`/`ldapr` are plain loads and `stlr` a plain store under TSO.
5. **No pointer authentication.** The simulator cache is arm64, not arm64e:
   44 hint-space PAC/BTI instructions and 1 non-hint in 436 M. Treat hint-space
   PAC as NOP; nothing else is needed.
6. **SIMD/FP is a small share, concentrated in graphics.** AdvSIMD arithmetic
   (outside loads/stores) is 0.97% of the cache; scalar FP 0.63%. CoreGraphics
   (5.4% AdvSIMD, 3.8% scalar FP) and QuartzCore (4.5% / 3.9%) are the heavy
   ones; UIKitCore's 2.9% is mostly `mov.16b` (moving CGFloat/CGRect values
   between v0-v3 and the callee-saved v8-v11). The q-register ld/st forms (`ldr/str/ldp/stp/ldur q`,
   1.4% of the cache) matter far more than any SIMD arithmetic family.
   Element-structure loads (`ld1`-`ld4`) are rare (0.01%).
7. **Extensions present, all rare**: FP16 arithmetic on h registers or
   .4h/.8h (41 653 instructions, 0.01%), FP16 conversions 29 033, h-register
   loads/stores 43 854; dotprod 2 283; i8mm 208; AES 3 521, SHA-1/2/3/512
   1 487, `pmull.1q` 481; CRC32 58; **SVE/SME 502** (static, in the whole cache)
   and 200 in host `libsystem_platform` (an SME/SVE memcpy-style path chosen at
   run time); MTE 193 (`libsystem_malloc`, plus `msr TCO`); FEAT_CMPBR
   `cb<cc>` 20 (2 in host libsystem_kernel); bf16 0. 10 732 words (0.002%)
   do not decode at all (data in `__text`). A few dozen newer instructions
   (`ldtp`/`sttp`, `casat`, `ldbfadd`, `whilehs`) appear as `other.*`.
8. **System registers**: the sim cache itself reads `TPIDRRO_EL0` only once;
   the 518 TSD reads are in the host libraries (`libsystem_kernel` 240,
   `libsystem_pthread` 208, `libsystem_platform` 70). Others: `FPCR`
   (mrs 108 / msr 441), `NZCV` (51/51), `FPSR`, `DIT`, `TCO`, `CNTVCT_EL0` and
   `CNTVCTSS_EL0`, `TPIDR_EL0`, and Apple implementation-defined
   `S3_6_C15_C1_5` / `S3_4_C15_C2_7` / `S3_5_C15_C*` (host
   libsystem_platform/pthread, used for runtime CPU feature checks; these need
   a defined answer). `svc` appears only in host `libsystem_kernel` (1 044).
   `brk` is 0.28% (1.23 M, Swift/ObjC traps: they are block ends, rarely run).
9. **The dynamic profile today is dyld_sim's launch work.** 95% of guest
   samples are in `dyld_sim`, 82% of those in mach-o load-command walking
   (`mach_o::Header::forEachLoadCommand`, `parse_segment_command`,
   `stringFromOffsetInLoadCommand`, `forEachSegment` blocks) while it binds
   the ~600 images UIKit pulls in through `JustInTimeLoader`. That loop is
   `ldr` imm / `ldr` reg-offset / `ldp` / `add` imm / `cmp` imm / `cbz`, so
   dynamically `ldst.gpr.regoff` (14.7%) and `cbz`/`cmp_imm` (8.5-8.7%)
   rank much higher than statically. Outside dyld_sim (4 253 samples:
   libobjc, CoreFoundation, malloc, libxpc, host libsystem_platform, Swift)
   the mix is close to the static one, with more `stp` pre-index (prologues),
   `ldapr` (2.5%) and `mrs TPIDRRO_EL0` (0.5%). The apps never reach steady
   state (no frame, they wait for FrontBoard), so this is a launch profile;
   it says nothing about rendering-time SIMD use.
10. **Register mapping.** Static GPR operand frequency: x8 16.1%, x0 14.4%,
    sp 12.6% (44% of all address bases), x19 6.0%, x20 5.5%, x1 5.4%, x9 5.0%,
    x29 5.0%, x21 3.6%, x22 3.5%, x2 3.4%, x23 2.4%, x24 2.0%, x30 1.9%,
    x3 1.7%, x10 1.7%. The top 16 cover 90.1% of operands; x18 is unused
    (<0.01%, platform register). Dynamically the dyld_sim loop shifts weight
    to x12/x13/x14 and x8-x11, so the fixed mapping should favour x0-x2,
    x8-x14, x19-x24, sp, x29, x30, with x3-x7, x15-x17 and x25-x28 spilled to
    memory.

## Priority tiers (summary)

Cumulative shares: static = whole cache, dynamic = all guest samples.
Generated list below; grouped here by translator work item.

| tier | work item | classes | cum. static | cum. dynamic |
|---|---|---|---:|---:|
| 1 | integer core | `mov` reg/imm, `add/sub/and/orr/eor` imm/reg/shifted, `movz/movk`, `adrp/adr`, `lsl/lsr/asr` imm | | |
| 1 | GPR loads/stores | `ldr/str` imm, unscaled, reg-offset, pre/post, `ldp/stp` offset/pre/post, `ldrsw`/`ldrs*`, FP `ldr/str d/s` imm, `ldr/str/ldp/stp q` imm/offset | | |
| 1 | control flow | `bl`, `b`, `cbz/cbnz`, `tbz/tbnz`, `ret`, `blr`, `b.cond` | | |
| 1 | flags | `cmp/cmn` imm/reg/ext, `tst/ands`, `adds/subs` (fused with the next consumer) | | |
| 1 | TSD | `mrs TPIDRRO_EL0` (host libs) | 95.4% | 99.3% |
| 2 | conditional select | `csel/csinc/csinv/csneg`, `cset/csetm`, `cinc/cneg`, `ccmp/ccmn`, `fcsel` | | |
| 2 | traps | `brk`, `udf`, `svc` (host libsystem_kernel) | | |
| 2 | SIMD moves and FP ld/st | `mov.16b`, `movi`, `dup/ins/umov`, `fmov` (gpr/imm), FP `ldp/stp/ldur/stur` d/s/q, regoff | | |
| 2 | memory ordering | `ldar`, `ldapr`, `stlr`, LSE `ldadd*/ldset*/ldclr*`, `cas*`, `swp*`, `dmb ish/ishld/ishst`, `isb` | | |
| 2 | mul/div, bitfield | `madd/msub/mul`, `smulh/umulh`, `smaddl/umaddl`, `udiv/sdiv`, `ubfx/sbfx/ubfiz/bfi/bfxil`, `sxtw`, `clz`, `rev/rbit`, `extr` | | |
| 2 | scalar FP (d, then s) | `fadd/fsub/fmul/fdiv/fneg/fabs/fsqrt`, `fmadd`, `fcmp/fccmp`, `fcvt*`/`scvtf`/`ucvtf`, `frint*`, `fmaxnm/fminnm` | | |
| 2 | AdvSIMD, graphics first | `.2d/.4s/.2s` FP arith, by-element `fmul/fmla`, int arith, logic, compare, shifts, widen/narrow, permutes, across-lanes, `tbl` | 99.9% | 100% |
| 3 | correctness tail | exclusives + `clrex`, `casp`, `ld1`-`ld4` structure ops, h-register FP16, FP16 converts, `mrs/msr` FPCR/FPSR/NZCV/DIT/TCO/CNTVCT and Apple ID registers, crypto (AES/SHA/PMULL), CRC32, dotprod, i8mm, MTE (treat `irg/stg/...` per FEAT_MTE absent), SVE/SME (report no SVE/SME to `libsystem_platform`'s feature check), `cb<cc>`, PAC hints as NOP, `prfm` as NOP | 100% | 100% |

The exact cumulative points of the generated list are in "Tiered priority list" below.

## Not measured

- No dynamic data from rendering or steady-state app work (the apps do not get
  a scene yet). Dynamic block length and flag pairing were not measured (perf
  samples single PCs); the static numbers are given.
- perf used the software `cpu-clock` event: OrbStack's VM exposes no PMU, so
  no hardware-cycle or retired-instruction sampling. Samples are wall-clock
  weighted, so long-latency instructions (loads that miss) are over-represented
  compared with an instruction count.
- Only `__text` was classified statically. `__stubs`/`__auth_stubs` and
  `__objc_stubs` (adrp/ldr/br and adrp/ldr/b sequences) are not in the static
  totals; they got at least 5.1% of the shared-cache samples dynamically
  (194 of 3 771; per-workload image lists are capped at 60 entries).
- Classification uses llvm-objdump's aliases (`mov`, `cmp`, `lsl`, `cset`...),
  so `mov` reg includes `orr`-alias moves and `mov` to/from sp (`add #0`).
- Only iOS 27.2 (24B8117) on one M3 Max Mac.

## Generated tables

### Classes ranked by whole-cache static share

| # | class | static % (whole cache) | static % (named images) | dynamic % (all guest) | dynamic % (guest minus dyld_sim) |
|---:|---|---:|---:|---:|---:|
| 1 | `int_alu.mov_reg` | 15.02 | 16.05 | 2.87 | 7.52 |
| 2 | `branch.bl` | 13.55 | 12.42 | 0.03 | 0.54 |
| 3 | `ldst.gpr.imm` | 12.38 | 11.19 | 21.07 | 17.52 |
| 4 | `int_alu.imm` | 11.51 | 10.67 | 15.08 | 10.79 |
| 5 | `ldst.gpr.pair_off` | 7.72 | 8.18 | 12.44 | 5.13 |
| 6 | `int_alu.pcrel` | 5.78 | 5.44 | 0.35 | 6.84 |
| 7 | `int_alu.mov_imm` | 5.42 | 5.24 | 0.94 | 4.73 |
| 8 | `branch.b` | 3.16 | 2.85 | 0.29 | 2.82 |
| 9 | `ldst.gpr.unscaled` | 2.49 | 2.29 | 4.23 | 0.75 |
| 10 | `flag_use.bcond` | 2.37 | 2.46 | 0.30 | 0.73 |
| 11 | `branch.cbz` | 2.22 | 2.16 | 8.67 | 4.40 |
| 12 | `int_alu.reg` | 1.64 | 1.98 | 3.37 | 2.99 |
| 13 | `branch.ret` | 1.49 | 1.56 | 1.17 | 1.15 |
| 14 | `flag_set.cmp_imm` | 1.29 | 1.46 | 8.51 | 4.00 |
| 15 | `flag_set.cmp_reg` | 1.07 | 1.05 | 1.22 | 4.33 |
| 16 | `int_alu.movwide` | 0.88 | 0.42 | 0.02 | 0.14 |
| 17 | `ldst.gpr.regoff` | 0.87 | 0.96 | 14.69 | 2.16 |
| 18 | `branch.tbz` | 0.77 | 0.75 | 0.31 | 1.95 |
| 19 | `branch.blr` | 0.73 | 0.87 | 0.12 | 0.00 |
| 20 | `ldst.gpr.pair_pre` | 0.72 | 0.74 | 0.40 | 6.96 |
| 21 | `ldst.gpr.pair_post` | 0.72 | 0.78 | 0.11 | 1.01 |
| 22 | `ldst.fp.imm` | 0.69 | 0.72 | 0.31 | 0.02 |
| 23 | `ldst.gpr_sext.imm` | 0.67 | 0.65 | 0.03 | 0.56 |
| 24 | `simd.ldst_q.imm` | 0.57 | 0.56 | 0.03 | 0.38 |
| 25 | `simd.ldst_q.pair_off` | 0.50 | 0.81 | 0.02 | 0.28 |
| 26 | `flag_use.csel` | 0.42 | 0.54 | <0.01 | 0.07 |
| 27 | `bitfield.shift_imm` | 0.38 | 0.43 | 0.15 | 1.25 |
| 28 | `int_alu.shifted` | 0.34 | 0.40 | 0.04 | 0.87 |
| 29 | `simd.mov_reg` | 0.31 | 0.99 | 0.00 | 0.00 |
| 30 | `simd.ldst_q.unscaled` | 0.30 | 0.41 | 0.11 | 0.02 |
| 31 | `system.brk` | 0.28 | 0.36 | 0.00 | 0.00 |
| 32 | `flag_set.adds_subs` | 0.23 | 0.25 | 0.21 | 1.06 |
| 33 | `ldst.fp.pair_off` | 0.22 | 0.56 | 0.00 | 0.00 |
| 34 | `simd.movi` | 0.18 | 0.26 | <0.01 | 0.02 |
| 35 | `fp_scalar.arith.d` | 0.15 | 0.30 | 0.00 | 0.00 |
| 36 | `flag_use.cset` | 0.13 | 0.16 | 0.02 | 0.31 |
| 37 | `lse.ldop` | 0.12 | 0.02 | 0.00 | 0.00 |
| 38 | `ldst.gpr.pre` | 0.12 | 0.07 | 0.03 | 0.05 |
| 39 | `ldst.gpr.post` | 0.12 | 0.09 | 0.77 | 1.25 |
| 40 | `branch.br` | 0.11 | 0.07 | <0.01 | 0.05 |
| 41 | `flag_set.tst_ands` | 0.11 | 0.14 | 0.67 | 1.22 |
| 42 | `simd.fp.arith` | 0.11 | 0.06 | 0.00 | 0.00 |
| 43 | `int_alu.shift_reg` | 0.10 | 0.17 | <0.01 | 0.02 |
| 44 | `flag_set.ccmp` | 0.10 | 0.08 | 0.16 | 0.00 |
| 45 | `acqrel.stlr` | 0.10 | 0.12 | 0.00 | 0.00 |
| 46 | `muldiv.madd_msub` | 0.09 | 0.10 | <0.01 | 0.02 |
| 47 | `fp_scalar.arith.s` | 0.09 | 0.08 | 0.00 | 0.00 |
| 48 | `fp_scalar.convert` | 0.08 | 0.10 | 0.00 | 0.00 |
| 49 | `muldiv.mul` | 0.08 | 0.06 | 0.00 | 0.00 |
| 50 | `simd.dup_ins_umov` | 0.08 | 0.10 | <0.01 | 0.02 |
| 51 | `fp_scalar.compare.d` | 0.08 | 0.19 | 0.00 | 0.00 |
| 52 | `ldst.fp.regoff` | 0.07 | 0.05 | 0.00 | 0.00 |
| 53 | `flag_use.fcsel` | 0.06 | 0.11 | 0.00 | 0.00 |
| 54 | `fp_scalar.fmov_gpr.d` | 0.05 | 0.09 | <0.01 | 0.02 |
| 55 | `bitfield.sign_zero_ext` | 0.05 | 0.05 | <0.01 | 0.12 |
| 56 | `ldst.fp.unscaled` | 0.05 | 0.05 | 0.19 | 0.00 |
| 57 | `simd.by_element.fp` | 0.05 | 0.03 | 0.00 | 0.00 |
| 58 | `simd.widen_narrow` | 0.05 | 0.04 | 0.00 | 0.00 |
| 59 | `flag_set.cmp_shifted` | 0.05 | 0.05 | 0.00 | 0.00 |
| 60 | `simd.logic` | 0.05 | 0.07 | 0.02 | 0.31 |
| | 160 more classes | 0.88 | 1.10 | 1.04 | 5.62 |

### Classes ranked by dynamic share (guest samples)

| # | class | dynamic % (all guest) | dynamic % (guest minus dyld_sim) | static % (whole cache) |
|---:|---|---:|---:|---:|
| 1 | `ldst.gpr.imm` | 21.07 | 17.52 | 12.38 |
| 2 | `int_alu.imm` | 15.08 | 10.79 | 11.51 |
| 3 | `ldst.gpr.regoff` | 14.69 | 2.16 | 0.87 |
| 4 | `ldst.gpr.pair_off` | 12.44 | 5.13 | 7.72 |
| 5 | `branch.cbz` | 8.67 | 4.40 | 2.22 |
| 6 | `flag_set.cmp_imm` | 8.51 | 4.00 | 1.29 |
| 7 | `ldst.gpr.unscaled` | 4.23 | 0.75 | 2.49 |
| 8 | `int_alu.reg` | 3.37 | 2.99 | 1.64 |
| 9 | `int_alu.mov_reg` | 2.87 | 7.52 | 15.02 |
| 10 | `flag_set.cmp_reg` | 1.22 | 4.33 | 1.07 |
| 11 | `branch.ret` | 1.17 | 1.15 | 1.49 |
| 12 | `int_alu.mov_imm` | 0.94 | 4.73 | 5.42 |
| 13 | `ldst.gpr.post` | 0.77 | 1.25 | 0.12 |
| 14 | `flag_set.cmp_extended` | 0.69 | 0.00 | 0.01 |
| 15 | `flag_set.tst_ands` | 0.67 | 1.22 | 0.11 |
| 16 | `ldst.gpr.pair_pre` | 0.40 | 6.96 | 0.72 |
| 17 | `int_alu.pcrel` | 0.35 | 6.84 | 5.78 |
| 18 | `branch.tbz` | 0.31 | 1.95 | 0.77 |
| 19 | `ldst.fp.imm` | 0.31 | 0.02 | 0.69 |
| 20 | `flag_use.bcond` | 0.30 | 0.73 | 2.37 |
| 21 | `branch.b` | 0.29 | 2.82 | 3.16 |
| 22 | `flag_set.adds_subs` | 0.21 | 1.06 | 0.23 |
| 23 | `ldst.fp.unscaled` | 0.19 | 0.00 | 0.05 |
| 24 | `flag_set.ccmp` | 0.16 | 0.00 | 0.10 |
| 25 | `bitfield.shift_imm` | 0.15 | 1.25 | 0.38 |
| 26 | `acqrel.ldapr` | 0.12 | 2.45 | 0.02 |
| 27 | `branch.blr` | 0.12 | 0.00 | 0.73 |
| 28 | `ldst.gpr.pair_post` | 0.11 | 1.01 | 0.72 |
| 29 | `simd.ldst_q.unscaled` | 0.11 | 0.02 | 0.30 |
| 30 | `bitfield.extract` | 0.05 | 0.16 | 0.04 |

### Top-level groups

| group | static % (whole cache) | static % (named) | dynamic % (all guest) | dynamic % (minus dyld_sim) |
|---|---:|---:|---:|---:|
| int_alu | 40.73 | 40.41 | 22.68 | 34.00 |
| loadstore | 28.36 | 28.31 | 54.47 | 36.54 |
| branch | 22.03 | 20.66 | 10.59 | 10.91 |
| flag_use | 3.00 | 3.30 | 0.32 | 1.11 |
| flag_set | 2.87 | 3.04 | 11.46 | 10.60 |
| simd | 0.97 | 1.72 | 0.05 | 1.01 |
| fp_scalar | 0.63 | 1.05 | 0.01 | 0.28 |
| bitfield | 0.57 | 0.73 | 0.21 | 1.62 |
| system | 0.31 | 0.38 | 0.03 | 0.66 |
| muldiv | 0.25 | 0.22 | 0.02 | 0.28 |
| lse | 0.13 | 0.04 | <0.01 | 0.14 |
| acqrel | 0.13 | 0.15 | 0.13 | 2.63 |
| padding | 0.02 | <0.01 | 0.00 | 0.00 |
| barrier | <0.01 | <0.01 | <0.01 | 0.02 |
| unknown | <0.01 | <0.01 | 0.00 | 0.00 |
| crypto | <0.01 | <0.01 | 0.00 | 0.00 |
| dotprod | <0.01 | <0.01 | 0.00 | 0.00 |
| sve_sme | <0.01 | 0.00 | 0.00 | 0.00 |
| excl | <0.01 | <0.01 | <0.01 | 0.19 |
| i8mm | <0.01 | 0.00 | 0.00 | 0.00 |
| mte | <0.01 | <0.01 | 0.00 | 0.00 |
| other | <0.01 | 0.00 | 0.00 | 0.00 |
| crc32 | <0.01 | 0.00 | 0.00 | 0.00 |
| pac | <0.01 | 0.00 | 0.00 | 0.00 |

### Per image: totals, FP/SIMD share, block length

| image | instructions | AdvSIMD % | FP scalar % | FP/SIMD ld/st (fp+q) % | LSE | excl | ldar/ldapr/stlr | insns per branch (all / excl. calls) |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| UIKitCore | 6730830 | 2.91 | 1.32 | 3.39 | 136 | 0 | 4833 | 3.40 / 11.22 |
| SwiftUI | 4141113 | 0.34 | 0.20 | 1.93 | 13 | 0 | 10873 | 5.23 / 13.30 |
| SwiftUICore | 3351587 | 0.97 | 0.95 | 5.35 | 826 | 0 | 6996 | 4.93 / 9.95 |
| Foundation | 2918303 | 0.15 | 0.27 | 2.53 | 412 | 0 | 2391 | 4.16 / 8.06 |
| CoreGraphics | 1322377 | 5.42 | 3.76 | 4.42 | 972 | 0 | 202 | 5.34 / 7.34 |
| libswiftCore | 971213 | 0.83 | 0.16 | 1.17 | 364 | 0 | 854 | 5.06 / 8.16 |
| QuartzCore | 771694 | 4.46 | 3.93 | 7.39 | 2155 | 0 | 389 | 4.92 / 7.73 |
| CoreFoundation | 474838 | 0.22 | 0.21 | 1.42 | 285 | 0 | 1698 | 4.14 / 7.06 |
| CoreText | 341372 | 1.26 | 1.26 | 3.50 | 1861 | 0 | 4095 | 4.44 / 7.06 |
| libsystem_c | 120264 | 0.28 | 0.20 | 1.82 | 66 | 0 | 1 | 4.21 / 5.72 |
| host:libsystem_kernel | 103056 | 0.41 | 0.01 | 5.27 | 56 | 12 | 0 | 4.17 / 5.20 |
| dyld_sim | 76125 | 0.72 | 0.01 | 3.12 | 16 | 0 | 17 | 4.96 / 7.73 |
| libsystem_malloc | 66540 | 0.18 | 0.05 | 0.63 | 97 | 0 | 15 | 4.86 / 6.65 |
| libdispatch | 60932 | 0.09 | 0.03 | 0.75 | 671 | 2 | 13 | 4.12 / 5.97 |
| libobjc.A | 42371 | 0.07 | 0.08 | 0.94 | 62 | 275 | 42 | 4.06 / 5.54 |
| host:libsystem_pthread | 20802 | 0.13 | 0.06 | 0.41 | 194 | 0 | 30 | 4.66 / 5.84 |
| host:libsystem_platform | 13784 | 1.65 | 0.36 | 1.55 | 168 | 24 | 12 | 4.29 / 5.37 |
| libz | 11675 | 0.90 | <0.01 | 0.80 | 0 | 0 | 0 | 5.19 / 6.24 |
| libsystem_kernel | 0 (empty __text in the sim cache: the host copy is loaded instead) | | | | | | | |
| libsystem_platform | 0 (empty __text in the sim cache: the host copy is loaded instead) | | | | | | | |
| libsystem_pthread | 0 (empty __text in the sim cache: the host copy is loaded instead) | | | | | | | |
| **whole cache** (1785 images) | 435860191 | | | | 559897 | 346 | 548666 | 4.05 / 9.59 |

### AdvSIMD families per image (% of the image's instructions)

| family | QuartzCore | CoreGraphics | SwiftUICore | UIKitCore | host:libsystem_kernel | CoreText | host:libsystem_platform | dyld_sim | Foundation | SwiftUI | libswiftCore | libsystem_c | libz | CoreFoundation | libsystem_malloc | libobjc.A | libdispatch | host:libsystem_pthread | whole cache |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `simd.mov_reg` | 0.61 | 0.87 | 0.53 | 2.43 | 0.00 | 0.63 | 0.09 | 0.06 | 0.04 | 0.25 | <0.01 | 0.04 | 0.05 | 0.04 | 0.00 | 0.00 | 0.00 | 0.00 | 0.31 |
| `simd.movi` | 0.63 | 0.54 | 0.22 | 0.39 | 0.27 | 0.43 | 0.01 | 0.23 | 0.08 | 0.07 | 0.15 | 0.21 | 0.09 | 0.12 | 0.05 | 0.02 | 0.09 | 0.06 | 0.18 |
| `simd.dup_ins_umov` | 0.76 | 0.87 | 0.06 | 0.02 | <0.01 | 0.03 | 0.09 | 0.02 | <0.01 | <0.01 | 0.06 | <0.01 | 0.12 | <0.01 | 0.06 | <0.01 | 0.00 | <0.01 | 0.08 |
| `simd.int_arith` | 0.27 | 0.39 | <0.01 | <0.01 | 0.01 | 0.02 | 0.06 | 0.16 | <0.01 | <0.01 | 0.10 | 0.01 | 0.10 | 0.01 | 0.04 | 0.05 | 0.00 | <0.01 | 0.04 |
| `simd.logic` | 0.33 | 0.49 | 0.05 | <0.01 | 0.03 | 0.03 | 0.67 | 0.01 | <0.01 | <0.01 | 0.24 | <0.01 | 0.20 | 0.01 | 0.02 | 0.00 | 0.00 | 0.02 | 0.05 |
| `simd.compare` | 0.09 | 0.09 | <0.01 | <0.01 | <0.01 | <0.01 | 0.30 | <0.01 | <0.01 | <0.01 | 0.01 | 0.00 | 0.00 | <0.01 | 0.00 | 0.00 | 0.00 | <0.01 | 0.01 |
| `simd.shift` | 0.08 | 0.19 | <0.01 | <0.01 | 0.00 | <0.01 | 0.00 | <0.01 | <0.01 | 0.00 | 0.08 | <0.01 | 0.02 | <0.01 | <0.01 | 0.00 | 0.00 | 0.00 | 0.02 |
| `simd.widen_narrow` | 0.12 | 0.45 | 0.01 | <0.01 | 0.08 | <0.01 | 0.00 | <0.01 | <0.01 | <0.01 | 0.15 | 0.00 | 0.12 | <0.01 | 0.00 | 0.00 | 0.00 | <0.01 | 0.05 |
| `simd.fp` | 1.13 | 0.75 | 0.06 | 0.04 | 0.00 | 0.06 | 0.00 | 0.00 | <0.01 | <0.01 | <0.01 | 0.00 | 0.00 | <0.01 | 0.00 | 0.00 | 0.00 | 0.00 | 0.14 |
| `simd.by_element` | 0.22 | 0.39 | 0.01 | <0.01 | 0.00 | 0.01 | 0.00 | 0.00 | <0.01 | <0.01 | 0.00 | 0.00 | 0.03 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.06 |
| `simd.permute` | 0.18 | 0.30 | 0.02 | <0.01 | <0.01 | <0.01 | 0.00 | 0.22 | <0.01 | <0.01 | 0.03 | 0.01 | 0.03 | <0.01 | 0.00 | 0.00 | 0.00 | 0.00 | 0.04 |
| `simd.tbl_tbx` | <0.01 | 0.06 | 0.00 | <0.01 | 0.00 | 0.01 | 0.06 | 0.00 | <0.01 | 0.00 | <0.01 | 0.00 | <0.01 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | <0.01 |
| `simd.across_lanes` | 0.04 | 0.04 | <0.01 | <0.01 | 0.01 | <0.01 | 0.38 | <0.01 | <0.01 | <0.01 | <0.01 | 0.00 | 0.09 | <0.01 | <0.01 | 0.00 | 0.00 | 0.02 | <0.01 |
| `simd.struct_ldst` | 0.07 | 0.05 | 0.04 | <0.01 | 0.02 | <0.01 | 0.10 | <0.01 | <0.01 | <0.01 | <0.01 | <0.01 | 0.09 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.03 |
| `simd.ldst_q` | 3.68 | 1.68 | 3.80 | 0.90 | 2.85 | 1.99 | 1.10 | 1.76 | 2.16 | 1.53 | 0.95 | 1.50 | 0.45 | 0.68 | 0.50 | 0.59 | 0.38 | 0.25 | 1.40 |
| `simd.scalar_int` | 0.00 | <0.01 | 0.00 | <0.01 | <0.01 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.04 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | <0.01 |

### General-register operand frequency (whole cache, w and x views merged)

| rank | register | % of GPR operands | cumulative % | % of address bases |
|---:|---|---:|---:|---:|
| 1 | x8 | 16.05 | 16.05 | 13.02 |
| 2 | x0 | 14.43 | 30.49 | 7.01 |
| 3 | sp | 12.57 | 43.06 | 44.47 |
| 4 | x19 | 5.96 | 49.02 | 7.15 |
| 5 | x20 | 5.45 | 54.47 | 4.33 |
| 6 | x1 | 5.38 | 59.85 | 1.13 |
| 7 | x9 | 5.00 | 64.85 | 2.69 |
| 8 | x29 | 4.96 | 69.82 | 6.35 |
| 9 | x21 | 3.65 | 73.46 | 2.08 |
| 10 | x22 | 3.49 | 76.95 | 3.52 |
| 11 | x2 | 3.44 | 80.40 | 0.53 |
| 12 | x23 | 2.36 | 82.75 | 1.27 |
| 13 | x24 | 2.02 | 84.77 | 1.07 |
| 14 | x30 | 1.92 | 86.70 | 0.01 |
| 15 | x3 | 1.74 | 88.43 | 0.36 |
| 16 | x10 | 1.68 | 90.11 | 0.74 |
| 17 | x25 | 1.58 | 91.70 | 0.89 |
| 18 | x26 | 1.36 | 93.05 | 0.77 |
| 19 | x27 | 1.12 | 94.18 | 0.69 |
| 20 | x28 | 0.98 | 95.16 | 0.64 |
| 21 | x11 | 0.90 | 96.06 | 0.34 |
| 22 | zr | 0.83 | 96.89 | 0.00 |
| 23 | x4 | 0.77 | 97.65 | 0.14 |
| 24 | x12 | 0.54 | 98.20 | 0.21 |
| 25 | x5 | 0.38 | 98.57 | 0.07 |
| 26 | x13 | 0.37 | 98.95 | 0.15 |
| 27 | x14 | 0.27 | 99.22 | 0.11 |
| 28 | x15 | 0.19 | 99.41 | 0.08 |
| 29 | x6 | 0.19 | 99.60 | 0.05 |
| 30 | x16 | 0.15 | 99.75 | 0.06 |
| 31 | x7 | 0.14 | 99.88 | 0.04 |
| 32 | x17 | 0.12 | 100.00 | 0.05 |
| 33 | x18 | <0.01 | 100.00 | <0.01 |

GPR operands per instruction: 1.48. `zr` is xzr/wzr, `sp` is sp/wsp; x29 = fp, x30 = lr.

Dynamic register ranking (all guest samples): x12 15.01%, x8 11.84%, x9 9.28%, sp 7.89%, x13 7.63%, x10 6.37%, x14 6.35%, x29 4.46%, x21 4.42%, x11 4.23%, x23 2.98%, x0 2.80%, x1 2.65%, x22 2.34%, x30 2.31%, x20 2.23%.

### Flags

- whole cache: 13039325 flag setters (12499472 integer, 539853 FP compare); 92.92% of integer setters and 88.21% of FP setters are immediately followed by a flag consumer; 89.15% of consumers immediately follow a setter. Setter fate within its block: consumed 99.47%, overwritten by another setter before any read 0.09%, block ends with flags unread 0.44%. Distance setter -> first consumer: 1: 93.21%, 2: 4.45%, 3: 1.09%, 4: 0.33%, 5: 0.26%, 6: 0.08%, 7: 0.07%, >=8: 0.51%.
- named images: 701295 flag setters (650501 integer, 50794 FP compare); 92.96% of integer setters and 88.27% of FP setters are immediately followed by a flag consumer; 89.43% of consumers immediately follow a setter. Setter fate within its block: consumed 99.74%, overwritten by another setter before any read 0.02%, block ends with flags unread 0.24%. Distance setter -> first consumer: 1: 92.87%, 2: 4.75%, 3: 1.48%, 4: 0.34%, 5: 0.29%, 6: 0.08%, 7: 0.06%, >=8: 0.14%.

### Feature presence (whole cache, static counts)

| feature | whole cache | % of whole cache |
|---|---:|---:|
| LSE atomics (cas/casp/swp/ld<op>/st<op>) | 559897 | 0.13 |
|   of which casp | 479 | <0.01 |
| exclusives (ldxr/stxr/ldaxr/stlxr/ldxp/stxp/clrex) | 346 | <0.01 |
| acquire/release (ldar/stlr) | 471376 | 0.11 |
| RCpc ldapr/ldapur | 77290 | 0.02 |
| barriers | 35901 | <0.01 |
| PAC hint-space (paciasp/autiasp/bti/xpaclri...) | 44 | <0.01 |
| PAC non-hint (retab/braa/blraa/ldraa/pacia...) | 1 | <0.01 |
| crypto (aes/sha/sha3/pmull.1q) | 5489 | <0.01 |
| crc32 | 58 | <0.01 |
| dotprod (sdot/udot) | 2283 | <0.01 |
| i8mm | 208 | <0.01 |
| bf16 | 0 | 0.00 |
| FP16 arithmetic (h-register or .4h/.8h FP ops; tag) | 41653 | <0.01 |
| FP16 conversions (fcvt to/from h, fcvtl/fcvtn .4h/.8h; tag) | 29033 | <0.01 |
| h-register FP loads/stores (tag) | 43854 | 0.01 |
| SVE/SME | 502 | <0.01 |
| MTE (irg/gmi/ldg/stg/st2g) | 193 | <0.01 |
| compare-and-branch cb<cc> (FEAT_CMPBR) | 20 | <0.01 |
| brk (traps: Swift/ObjC runtime checks) | 1227337 | 0.28 |
| udf non-zero | 99651 | 0.02 |
| udf #0 (padding) | 66741 | 0.02 |
| svc | 1 | <0.01 |
| <unknown> (undecodable with +all) | 10732 | <0.01 |
| other.* (decoded, unclassified) | 116 | <0.01 |

Host libraries (macOS arm64 slices dyld_sim loads): libsystem_kernel 103056 insns, system.svc 1044, system.mrs TPIDRRO_EL0 240, lse.ldop 50, barrier.dmb ish 16, excl.load 6, excl.store 6, lse.cas 6, barrier.isb 4, system.mrs CNTVCTSS_EL0 4, system.mrs CNTVCT_EL0 4, system.mrs S3_4_C15_C10_6 4, system.mrs TPIDR_EL0 4, branch.cmpbr 2; libsystem_platform 13784 insns, sve_sme 200, lse.cas 84, system.mrs TPIDRRO_EL0 70, lse.ldop 60, system.msr S3_5_C15_C11_6 28, system.msr S3_5_C15_C1_4 28, system.msr TCO 24, lse.swp 18, excl.clrex 10, barrier.dsb ish 8, excl.load 8, acqrel.ldapr 6, acqrel.stlr 6, excl.store 6, lse.casp 6, barrier.dmb ishld 4, system.mrs CNTVCT_EL0 4, system.msr DIT 4, barrier.dmb ish 2, barrier.isb 2, barrier.sb 2, system.mrs DIT 2; libsystem_pthread 20802 insns, system.mrs TPIDRRO_EL0 208, lse.cas 170, barrier.isb 24, acqrel.stlr 12, barrier.dmb ishst 12, lse.casp 12, system.mrs S3_4_C15_C2_7 12, system.mrs S3_6_C15_C1_5 12, system.msr S3_4_C15_C2_7 12, system.msr S3_6_C15_C1_5 12, acqrel.ldar 10, acqrel.ldapr 8, lse.swp 8, lse.ldop 4, barrier.dmb ishld 2, system.mrs TPIDR_EL0 2.

### System registers (mrs/msr, whole cache + host libraries)

`mrs TPIDRRO_EL0` 519, `msr FPCR` 441, `mrs S3_6_C15_C1_5` 161, `mrs FPCR` 108, `msr S3_4_C15_C2_7` 88, `msr S3_6_C15_C1_5` 88, `mrs S3_4_C15_C2_7` 87, `msr TCO` 66, `mrs NZCV` 51, `msr NZCV` 51, `mrs CNTVCT_EL0` 38, `msr DIT` 36, `mrs DIT` 32, `msr S3_5_C15_C11_6` 28, `msr S3_5_C15_C1_4` 28, `mrs CNTVCTSS_EL0` 9, `mrs S3_4_C15_C10_6` 9, `mrs FPSR` 8, `mrs TPIDR_EL0` 6, `msr FPSR` 5, `mrs S2_6_C2_C10_1` 3, `msr S0_0_C0_C0_0` 2, `mrs CNTFRQ_EL0` 1, `mrs TPIDR2_EL0` 1, `msr S0_1_C1_C14_3` 1, `msr TPIDR2_EL0` 1.

### Top 60 mnemonics (whole cache; Apple syntax, arrangement suffix kept)

`mov` 20.45, `bl` 13.55, `add` 9.78, `ldr` 9.36, `adrp` 5.76, `stp` 5.10, `ldp` 4.83, `str` 3.94, `b` 3.16, `sub` 2.41, `cmp` 2.28, `cbz` 1.74, `ldur` 1.50, `ret` 1.49, `stur` 1.18, `b.ne` 0.92, `movk` 0.88, `and` 0.79, `blr` 0.73, `ldrb` 0.67, `b.eq` 0.62, `ldrsw` 0.57, `strb` 0.55, `tbz` 0.48, `cbnz` 0.47, `csel` 0.37, `orr` 0.36, `mov.16b` 0.31, `tbnz` 0.30, `brk` 0.28, `strh` 0.22, `lsr` 0.22, `lsl` 0.20, `subs` 0.17, `b.hs` 0.17, `movi.2d` 0.15, `cmn` 0.15, `b.lo` 0.14, `fmov` 0.14, `cset` 0.13, `b.hi` 0.12, `fcmp` 0.12, `br` 0.11, `ldrh` 0.11, `ldrsb` 0.11, `ccmp` 0.10, `stlr` 0.10, `tst` 0.10, `eor` 0.09, `sturb` 0.08, `mul` 0.08, `b.lt` 0.08, `madd` 0.08, `fadd` 0.07, `b.ls` 0.07, `ldadd` 0.07, `fmul` 0.06, `fcsel` 0.06, `bic` 0.06, `adds` 0.06.

### Tiered priority list

Order: by the larger of whole-cache static share and dynamic share. Tier 1 runs until 95% of static instructions and 95% of dynamic samples are covered; tier 2 until 99.9% of both; tier 3 is the rest (rare, but most of it is needed for correctness: atomics, barriers, system registers, traps).

| tier | class | static % | cum. static % | dynamic % | cum. dynamic % |
|---|---|---:|---:|---:|---:|
| 1 | `ldst.gpr.imm` | 12.38 | 12.38 | 21.07 | 21.07 |
| 1 | `int_alu.imm` | 11.51 | 23.88 | 15.08 | 36.14 |
| 1 | `int_alu.mov_reg` | 15.02 | 38.90 | 2.87 | 39.01 |
| 1 | `ldst.gpr.regoff` | 0.87 | 39.77 | 14.69 | 53.70 |
| 1 | `branch.bl` | 13.55 | 53.32 | 0.03 | 53.73 |
| 1 | `ldst.gpr.pair_off` | 7.72 | 61.04 | 12.44 | 66.17 |
| 1 | `branch.cbz` | 2.22 | 63.25 | 8.67 | 74.84 |
| 1 | `flag_set.cmp_imm` | 1.29 | 64.54 | 8.51 | 83.35 |
| 1 | `ldst.gpr.pair_pre` | 0.72 | 65.26 | 0.40 | 83.75 |
| 1 | `int_alu.pcrel` | 5.78 | 71.04 | 0.35 | 84.10 |
| 1 | `int_alu.mov_imm` | 5.42 | 76.46 | 0.94 | 85.04 |
| 1 | `flag_set.cmp_reg` | 1.07 | 77.53 | 1.22 | 86.27 |
| 1 | `ldst.gpr.unscaled` | 2.49 | 80.02 | 4.23 | 90.50 |
| 1 | `int_alu.reg` | 1.64 | 81.66 | 3.37 | 93.87 |
| 1 | `branch.b` | 3.16 | 84.82 | 0.29 | 94.16 |
| 1 | `acqrel.ldapr` | 0.02 | 84.84 | 0.12 | 94.28 |
| 1 | `flag_use.bcond` | 2.37 | 87.21 | 0.30 | 94.58 |
| 1 | `branch.tbz` | 0.77 | 87.98 | 0.31 | 94.89 |
| 1 | `branch.ret` | 1.49 | 89.47 | 1.17 | 96.06 |
| 1 | `bitfield.shift_imm` | 0.38 | 89.85 | 0.15 | 96.21 |
| 1 | `ldst.gpr.post` | 0.12 | 89.97 | 0.77 | 96.98 |
| 1 | `flag_set.tst_ands` | 0.11 | 90.08 | 0.67 | 97.65 |
| 1 | `flag_set.adds_subs` | 0.23 | 90.31 | 0.21 | 97.86 |
| 1 | `ldst.gpr.pair_post` | 0.72 | 91.03 | 0.11 | 97.97 |
| 1 | `int_alu.movwide` | 0.88 | 91.91 | 0.02 | 97.99 |
| 1 | `int_alu.shifted` | 0.34 | 92.25 | 0.04 | 98.03 |
| 1 | `branch.blr` | 0.73 | 92.98 | 0.12 | 98.15 |
| 1 | `ldst.fp.imm` | 0.69 | 93.67 | 0.31 | 98.46 |
| 1 | `flag_set.cmp_extended` | 0.01 | 93.69 | 0.69 | 99.15 |
| 1 | `ldst.gpr_sext.imm` | 0.67 | 94.36 | 0.03 | 99.17 |
| 1 | `simd.across_lanes` | <0.01 | 94.37 | 0.03 | 99.20 |
| 1 | `simd.ldst_q.imm` | 0.57 | 94.94 | 0.03 | 99.23 |
| 1 | `system.mrs TPIDRRO_EL0` | <0.01 | 94.94 | 0.03 | 99.26 |
| 1 | `simd.ldst_q.pair_off` | 0.50 | 95.44 | 0.02 | 99.28 |
| 2 | `flag_use.csel` | 0.42 | 95.86 | <0.01 | 99.28 |
| 2 | `simd.mov_reg` | 0.31 | 96.17 | 0.00 | 99.28 |
| 2 | `flag_use.cset` | 0.13 | 96.30 | 0.02 | 99.29 |
| 2 | `simd.logic` | 0.05 | 96.35 | 0.02 | 99.31 |
| 2 | `simd.ldst_q.unscaled` | 0.30 | 96.65 | 0.11 | 99.41 |
| 2 | `system.brk` | 0.28 | 96.93 | 0.00 | 99.41 |
| 2 | `fp_scalar.fmov_gpr.s` | 0.03 | 96.95 | 0.01 | 99.43 |
| 2 | `ldst.fp.pair_off` | 0.22 | 97.18 | 0.00 | 99.43 |
| 2 | `ldst.fp.unscaled` | 0.05 | 97.23 | 0.19 | 99.62 |
| 2 | `acqrel.ldar` | <0.01 | 97.23 | <0.01 | 99.63 |
| 2 | `muldiv.high` | 0.01 | 97.25 | <0.01 | 99.64 |
| 2 | `simd.movi` | 0.18 | 97.43 | <0.01 | 99.64 |
| 2 | `excl.clrex` | <0.01 | 97.43 | <0.01 | 99.65 |
| 2 | `simd.ldst_q.pre` | <0.01 | 97.43 | <0.01 | 99.65 |
| 2 | `bitfield.extract` | 0.04 | 97.47 | 0.05 | 99.70 |
| 2 | `flag_set.ccmp` | 0.10 | 97.58 | 0.16 | 99.86 |
| 2 | `fp_scalar.arith.d` | 0.15 | 97.72 | 0.00 | 99.86 |
| 2 | `simd.ldst_q.post` | <0.01 | 97.73 | <0.01 | 99.87 |
| 2 | `ldst.gpr_sext.regoff` | <0.01 | 97.74 | 0.04 | 99.91 |
| 2 | `bitfield.sign_zero_ext` | 0.05 | 97.79 | <0.01 | 99.91 |
| 2 | `lse.ldop` | 0.12 | 97.90 | 0.00 | 99.91 |
| 2 | `ldst.gpr.pre` | 0.12 | 98.02 | 0.03 | 99.95 |
| 2 | `branch.br` | 0.11 | 98.13 | <0.01 | 99.95 |
| 2 | `simd.fp.arith` | 0.11 | 98.24 | 0.00 | 99.95 |
| 2 | `int_alu.shift_reg` | 0.10 | 98.35 | <0.01 | 99.95 |
| 2 | `acqrel.stlr` | 0.10 | 98.45 | 0.00 | 99.95 |
| 2 | `lse.cas` | 0.01 | 98.46 | <0.01 | 99.96 |
| 2 | `int_alu.extended` | 0.04 | 98.49 | <0.01 | 99.96 |
| 2 | `muldiv.madd_msub` | 0.09 | 98.59 | <0.01 | 99.97 |
| 2 | `fp_scalar.arith.s` | 0.09 | 98.67 | 0.00 | 99.97 |
| 2 | `fp_scalar.convert` | 0.08 | 98.75 | 0.00 | 99.97 |
| 2 | `muldiv.mul` | 0.08 | 98.83 | 0.00 | 99.97 |
| 2 | `simd.dup_ins_umov` | 0.08 | 98.91 | <0.01 | 99.97 |
| 2 | `fp_scalar.compare.d` | 0.08 | 98.99 | 0.00 | 99.97 |
| 2 | `muldiv.div` | 0.02 | 99.01 | <0.01 | 99.97 |
| 2 | `bitfield.clz_cls` | 0.03 | 99.04 | <0.01 | 99.98 |
| 2 | `system.svc` | <0.01 | 99.04 | <0.01 | 99.98 |
| 2 | `ldst.fp.regoff` | 0.07 | 99.10 | 0.00 | 99.98 |
| 2 | `flag_use.fcsel` | 0.06 | 99.16 | 0.00 | 99.98 |
| 2 | `fp_scalar.fmov_gpr.d` | 0.05 | 99.22 | <0.01 | 99.98 |
| 2 | `simd.by_element.fp` | 0.05 | 99.27 | 0.00 | 99.98 |
| 2 | `simd.widen_narrow` | 0.05 | 99.32 | 0.00 | 99.98 |
| 2 | `flag_set.cmp_shifted` | 0.05 | 99.36 | 0.00 | 99.98 |
| 2 | `lse.swp` | <0.01 | 99.36 | <0.01 | 99.98 |
| 2 | `fp_scalar.compare.s` | 0.05 | 99.41 | 0.00 | 99.98 |
| 2 | `fp_scalar.fmov_imm.d` | 0.05 | 99.46 | 0.00 | 99.98 |
| 2 | `muldiv.long` | 0.04 | 99.50 | <0.01 | 99.99 |
| 2 | `simd.int_arith` | 0.04 | 99.53 | <0.01 | 99.99 |
| 2 | `simd.permute` | 0.04 | 99.57 | 0.00 | 99.99 |
| 2 | `bitfield.rev_rbit` | 0.03 | 99.60 | <0.01 | 99.99 |
| 2 | `ldst.fp.pair_post` | 0.03 | 99.63 | 0.00 | 99.99 |
| 2 | `ldst.fp.pair_pre` | 0.03 | 99.65 | <0.01 | 99.99 |
| 2 | `excl.load` | <0.01 | 99.65 | <0.01 | 99.99 |
| 2 | `simd.compare` | 0.01 | 99.66 | <0.01 | 99.99 |
| 2 | `barrier.isb` | <0.01 | 99.66 | <0.01 | 99.99 |
| 2 | `ldst.gpr_sext.pre` | <0.01 | 99.67 | <0.01 | 100.00 |
| 2 | `fp_scalar.round.d` | <0.01 | 99.67 | <0.01 | 100.00 |
| 2 | `system.mrs CNTVCT_EL0` | <0.01 | 99.67 | <0.01 | 100.00 |
| 2 | `system.nop` | <0.01 | 99.67 | <0.01 | 100.00 |
| 2 | `system.udf` | 0.02 | 99.70 | 0.00 | 100.00 |
| 2 | `flag_use.cinc_cneg` | 0.02 | 99.72 | 0.00 | 100.00 |
| 2 | `fp_scalar.fma.s` | 0.02 | 99.74 | 0.00 | 100.00 |
| 2 | `bitfield.bfi_bfxil` | 0.02 | 99.76 | 0.00 | 100.00 |
| 2 | `simd.struct_ldst.single_lane` | 0.02 | 99.78 | 0.00 | 100.00 |
| 2 | `fp_scalar.fmov_imm.s` | 0.02 | 99.79 | 0.00 | 100.00 |
| 2 | `ldst.gpr_sext.unscaled` | 0.02 | 99.81 | 0.00 | 100.00 |
| 2 | `simd.fp.convert_round` | 0.02 | 99.83 | 0.00 | 100.00 |
| 2 | `bitfield.insert_zero` | 0.02 | 99.84 | 0.00 | 100.00 |
| 2 | `simd.ldst_q.regoff` | 0.02 | 99.86 | 0.00 | 100.00 |
| 2 | `simd.shift` | 0.02 | 99.88 | 0.00 | 100.00 |
| 2 | `padding.udf0` | 0.02 | 99.89 | 0.00 | 100.00 |
| 2 | `ldst.fp.post` | 0.01 | 99.91 | 0.00 | 100.00 |
| 3 | `fp_scalar.fma.d` | 0.01 | 99.92 | 0.00 | 100.00 |
| 3 | `simd.fp.compare` | 0.01 | 99.93 | 0.00 | 100.00 |
| 3 | `simd.struct_ldst.ld1_st1` | 0.01 | 99.94 | 0.00 | 100.00 |
| 3 | `simd.ldst_q.pair_post` | <0.01 | 99.95 | 0.00 | 100.00 |
| 3 | `simd.by_element.int` | <0.01 | 99.95 | 0.00 | 100.00 |
| 3 | `fp_scalar.minmax.s` | <0.01 | 99.96 | 0.00 | 100.00 |
| 3 | `barrier.dmb ish` | <0.01 | 99.96 | 0.00 | 100.00 |
| 3 | `simd.tbl_tbx` | <0.01 | 99.97 | 0.00 | 100.00 |
| 3 | `ldst.gpr_sext.pair_off` | <0.01 | 99.97 | 0.00 | 100.00 |
| 3 | `ldst.fp.pre` | <0.01 | 99.98 | 0.00 | 100.00 |
| 3 | `simd.struct_ldst.ld2_4_st2_4` | <0.01 | 99.98 | 0.00 | 100.00 |
| 3 | `fp_scalar.minmax.d` | <0.01 | 99.98 | 0.00 | 100.00 |
| 3 | `unknown` | <0.01 | 99.98 | 0.00 | 100.00 |
| 3 | `fp_scalar.round.s` | <0.01 | 99.98 | 0.00 | 100.00 |
| 3 | `ldst.gpr_sext.post` | <0.01 | 99.99 | 0.00 | 100.00 |
| 3 | `barrier.dmb ishst` | <0.01 | 99.99 | 0.00 | 100.00 |
| 3 | `simd.struct_ldst.ld1r_replicate` | <0.01 | 99.99 | 0.00 | 100.00 |
| 3 | `flag_use.adc_sbc` | <0.01 | 99.99 | 0.00 | 100.00 |
| 3 | `barrier.dmb ishld` | <0.01 | 99.99 | 0.00 | 100.00 |
| 3 | `ldst.prfm` | <0.01 | 99.99 | 0.00 | 100.00 |
| 3 | `crypto.aes` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.compare.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `bitfield.extr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.arith.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `dotprod` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crypto.sha3` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.fmov_gpr.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.fma.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.fmov_imm.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `simd.ldst_q.pair_pre` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.fmov_reg.d` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `sve_sme` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crypto.pmull` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `lse.casp` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr FPCR` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `simd.scalar_int` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crypto.sha512` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crypto.sha1` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `i8mm` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `mte` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.fp.literal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.round.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs S3_6_C15_C1_5` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.dc` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crypto.sha2` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr.literal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `simd.ldst_q.pair_nontemporal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs FPCR` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `excl.store` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.minmax.h` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr S3_4_C15_C2_7` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr S3_6_C15_C1_5` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs S3_4_C15_C2_7` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs NZCV` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr NZCV` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crc32.crc32c` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `pac.hint` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr.pair_nontemporal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr TCO` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr DIT` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs DIT` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr_sext.pair_post` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.fcmgt` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `branch.cmpbr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `simd.ldst_q.literal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.sttp` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldtp` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.fp.pair_nontemporal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr_sext.literal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.yield` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `fp_scalar.fmov_reg.s` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldtnp` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.fcmeq` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `crc32.crc32` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `excl.pair` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs FPSR` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.stltxr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.sttnp` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr_sext.unpriv` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs CNTVCTSS_EL0` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr FPSR` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs S3_4_C15_C10_6` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.wfe` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr.unpriv` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.casalt` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.whilehs` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldbfminnmal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `ldst.gpr_sext.pair_pre` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldbfminl` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs S2_6_C2_C10_1` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `barrier.dsb sy` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `barrier.dmb sy` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr S0_0_C0_C0_0` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.msrr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `bitfield.minmax` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.cpymrt` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.setm` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `barrier.sb` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.cast` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldatxr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldtsetl` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.sttxr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldtsetal` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr S0_1_C1_C14_3` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs CNTFRQ_EL0` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.msr TPIDR2_EL0` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldbfadda` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.tlbi` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `system.mrs TPIDR2_EL0` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.casat` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.addsvl` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldtxr` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `pac.nonhint` | <0.01 | 100.00 | 0.00 | 100.00 |
| 3 | `other.ldfadd` | <0.01 | 100.00 | 0.00 | 100.00 |

