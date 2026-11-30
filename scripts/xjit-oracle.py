#!/usr/bin/env python3
"""Differential test of the xjit translator against Unicorn (CPU model 'max')
for the instruction classes the real iOS frameworks use beyond scripts/oracle.py:
AdvSIMD (every data-processing group), scalar FP, FP16, structure loads/stores,
LSE atomics, CAS/CASP, exclusives, acquire/release, ADC/SBC, BFM, CRC32.

Random encodings are drawn inside each group's encoding mask. An encoding
Unicorn rejects as undefined is dropped; every remaining case must match
Unicorn on all X/SP/NZCV/V/FPSR, data and stack bytes, PC and instruction count.

  pip install unicorn==2.1.4
  cargo build --release --example oracle_batch
  python3 scripts/xjit-oracle.py --engine xjit --output artifacts/xjit-oracle.json
"""
import argparse
import json
import random
import struct
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import oracle  # noqa: E402
from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_HOOK_INTR, UC_HOOK_CODE, UcError  # noqa: E402
from unicorn import arm64_const as arm  # noqa: E402

SVC = oracle.SVC
DATA = oracle.DATA
H_EDGES = [0, 0x8000, 0x7c00, 0xfc00, 0x7e00, 0x7e01, 0xfe02, 0x7c01, 0x3c00, 0xbc00, 0x0001, 0x03ff, 0x0400, 0x7bff, 0x3800, 0x3555, 0xc000]


def fp_vreg(rng):
    kind = rng.randrange(4)
    if kind == 0:
        lanes = [rng.choice(oracle.D_EDGES) if rng.randrange(3) else rng.getrandbits(64) for _ in range(2)]
        return lanes[0] | lanes[1] << 64
    if kind == 1:
        v = 0
        for i in range(4):
            v |= (rng.choice(oracle.S_EDGES) if rng.randrange(3) else rng.getrandbits(32)) << (32 * i)
        return v
    if kind == 2:
        v = 0
        for i in range(8):
            v |= (rng.choice(H_EDGES) if rng.randrange(3) else rng.getrandbits(16)) << (16 * i)
        return v
    v = 0
    for i in range(16):
        v |= rng.choice([0, 1, 0x7f, 0x80, 0xff, rng.getrandbits(8)]) << (8 * i)
    return v


def base_case(rng, words, kind):
    edges = [0, 1, 0xffffffff, 0x80000000, 0x7fffffff, 0xffffffffffffffff, 0x8000000000000000, 0x7fffffffffffffff]
    regs = [rng.choice(edges) if rng.randrange(2) else rng.getrandbits(64) for _ in range(31)]
    c = dict(kind=kind, words=words + [SVC], x=regs, sp=oracle.STACK + 2048, nzcv=rng.randrange(16) << 28,
             data=rng.randbytes(512), stack=rng.randbytes(4096), v=[fp_vreg(rng) for _ in range(32)], fpcr=0,
             fpsr=rng.choice([0, 0x9f, 0x08000000]))
    c['x'][20] = DATA + 128
    c['x'][21] = rng.choice([0, 16, 32, 48])
    return c


def rand_in(rng, value, mask):
    return (value & mask) | (rng.getrandbits(32) & ~mask & 0xffffffff)


# (kind, fixed value, fixed mask, fixups) -- fixups force register fields.
def fix_mem(w):
    return (w & ~(31 << 5)) | (20 << 5)


GROUPS = [
    ('simd_copy', 0x0e000400, 0x9fe08400, None),
    ('simd_permute', 0x0e000800, 0xbf208c00, None),
    ('simd_ext', 0x2e000000, 0xbfe08400, None),
    ('simd_tbl', 0x0e000000, 0xbfe08c00, None),
    ('simd_modified_imm', 0x0f000400, 0x9ff80400, None),
    ('simd_shift_imm', 0x0f000400, 0x9f800400, None),
    ('simd_by_element', 0x0f000000, 0x9f000400, None),
    ('simd_three_same', 0x0e200400, 0x9f200400, None),
    ('simd_three_same_fp16', 0x0e400400, 0x9f60c400, None),
    ('simd_three_diff', 0x0e200000, 0x9f200c00, None),
    ('simd_two_misc', 0x0e200800, 0x9f3e0c00, None),
    ('simd_two_misc_fp16', 0x0e780800, 0x9f7e0c00, None),
    ('simd_scalar_two_misc_fp16', 0x5e780800, 0xdf7e0c00, None),
    ('simd_across', 0x0e300800, 0x9f3e0c00, None),
    ('simd_scalar_three_same', 0x5e200400, 0xdf200400, None),
    ('simd_scalar_two_misc', 0x5e200800, 0xdf3e0c00, None),
    ('simd_scalar_pairwise', 0x5e300800, 0xdf3e0c00, None),
    ('simd_scalar_shift_imm', 0x5f000400, 0xdf800400, None),
    ('simd_scalar_by_element', 0x5f000000, 0xdf000400, None),
    ('simd_scalar_dup', 0x5e000400, 0xdfe08400, None),
    ('simd_aes', 0x4e284800, 0xffffcc00, None),
    ('crypto_sha_3reg', 0x5e000000, 0xff208c00, None),
    ('crypto_sha_2reg', 0x5e280800, 0xff3e0c00, None),
    ('crypto_sha512', 0xce608000, 0xffe0f000, None),
    ('crypto_sha512su0', 0xcec08000, 0xfffffc00, None),
    ('crypto_sha3_logic', 0xce000000, 0xff808000, None),
    ('crypto_xar', 0xce800000, 0xffe00000, None),
    ('fp_1src', 0x1e204000, 0x5f207c00, None),
    ('fp_2src', 0x1e200800, 0x5f200c00, None),
    ('fp_3src', 0x1f000000, 0x5f000000, None),
    ('fp_compare', 0x1e202000, 0x5f203c00, None),
    ('fp_ccmp', 0x1e200400, 0x5f200c00, None),
    ('fp_csel', 0x1e200c00, 0x5f200c00, None),
    ('fp_fmov_imm', 0x1e201000, 0x5f201fe0, None),
    ('fp_int_conv', 0x1e200000, 0x5f20fc00, None),
    ('fp_fixed_conv', 0x1e000000, 0x5f200000, None),
    ('simd_ldst_multiple', 0x0c000000, 0xbfbf0000, fix_mem),
    ('simd_ldst_multiple_post', 0x0c9f0000, 0xbfbf0000, fix_mem),
    ('simd_ldst_single', 0x0d000000, 0xbf9f0000, fix_mem),
    ('simd_ldst_single_post', 0x0d9f0000, 0xbf9f0000, fix_mem),
    ('lse_atomic', 0x38200000, 0x3f200c00, fix_mem),
    ('ldapr_stlur', 0x19000000, 0x3f200c00, fix_mem),
    ('adc_sbc', 0x1a000000, 0x1fe0fc00, None),
    ('ccmp_ccmn', 0x1a400000, 0x1fe00410, None),
    ('csel', 0x1a800000, 0x1fe00800, None),
    ('bitfield', 0x13000000, 0x1f800000, None),
    ('dp1', 0x5ac00000, 0x7fff0000, None),
    ('dp2', 0x1ac00000, 0x7fe00000, None),
    ('dp3', 0x1b000000, 0x7f000000, None),
    ('extract', 0x13800000, 0x7fa00000, None),
]


def special_cases(rng, out):
    def add(words, kind, **over):
        c = base_case(rng, words, kind)
        c.update(over)
        out.append(c)
    # CAS / CASP / LDAR / STLR (aligned base)
    for _ in range(300):
        size = rng.randrange(4)
        w = 0x08a07c00 | size << 30 | rng.randrange(2) << 22 | rng.randrange(32) << 16 | rng.randrange(2) << 15 | 20 << 5 | rng.randrange(32)
        add([w], 'lse_cas')
        if rng.randrange(2):  # make the compare succeed sometimes
            c = out[-1]
            rs = (w >> 16) & 31
            if rs != 31:
                c['x'][rs] = int.from_bytes(c['data'][128:136], 'little')
    for _ in range(200):
        sz = rng.randrange(2)
        rs = rng.randrange(15) * 2
        rt = rng.randrange(15) * 2
        w = 0x08207c00 | sz << 30 | rng.randrange(2) << 22 | rs << 16 | rng.randrange(2) << 15 | 20 << 5 | rt
        add([w], 'lse_casp')
        if rng.randrange(2):
            c = out[-1]
            lo = int.from_bytes(c['data'][128:136], 'little')
            if sz == 0:
                c['x'][rs] = lo & 0xffffffff
                c['x'][rs + 1] = lo >> 32
            else:
                c['x'][rs] = lo
                c['x'][rs + 1] = int.from_bytes(c['data'][136:144], 'little')
    for _ in range(200):
        size = rng.randrange(4)
        load = rng.randrange(2)
        o0 = rng.randrange(2)
        w = 0x08800000 | size << 30 | 1 << 23 | load << 22 | 31 << 16 | o0 << 15 | 31 << 10 | 20 << 5 | rng.randrange(31)
        add([w], 'ldar_stlr')
    # Exclusive pairs: LDXR then STXR to the same address (succeeds), and a
    # STXR without a reservation (fails).
    for _ in range(200):
        size = rng.randrange(4)
        t = rng.randrange(20)
        s = rng.choice([22, 23, 24])
        t2 = rng.choice([25, 26, 27])
        acq = rng.randrange(2)
        ld = 0x085f7c00 | size << 30 | acq << 15 | 20 << 5 | t
        st = 0x08007c00 | size << 30 | s << 16 | acq << 15 | 20 << 5 | t2
        add([ld, st], 'exclusive_pair_success')
        add([st], 'exclusive_no_reservation')
        add([ld, 0xd503305f, st], 'exclusive_clrex_fails')
    for _ in range(100):
        sz = rng.randrange(2)
        ld = 0x887f0000 | sz << 30 | 25 << 10 | 20 << 5 | 3
        st = 0x88200000 | sz << 30 | 22 << 16 | 26 << 10 | 20 << 5 | 27
        add([ld, st], 'exclusive_pair_ldxp_stxp')
    # CRC32 / CRC32C
    for _ in range(200):
        sf = rng.randrange(2)
        sz = 3 if sf else rng.randrange(3)
        w = 0x1ac04000 | sf << 31 | rng.randrange(32) << 16 | rng.randrange(2) << 12 | sz << 10 | rng.randrange(32) << 5 | rng.randrange(32)
        add([w], 'crc32')
    # TPIDR_EL0 round trip, NZCV mrs/msr
    for _ in range(50):
        t = rng.randrange(31)
        add([0xd51bd040 | t, 0xd53bd040 | ((t + 1) % 31)], 'tpidr_roundtrip')
        add([0xd53b4200 | t], 'mrs_nzcv')
        add([0xd51b4200 | t], 'msr_nzcv')
        out[-1]['x'][t] &= 0xf0000000
    # Deferred flag stores: `cmp; b.cond` ends a block and the successors read
    # NZCV first (b.cond / csel / adc), sometimes in a loop.
    for _ in range(300):
        a, b = rng.randrange(31), rng.randrange(31)
        setter = rng.choice([0xeb000000 | b << 16 | a << 5 | 31, 0x6b000000 | b << 16 | a << 5 | 31,
                             0xf1000000 | rng.randrange(4096) << 10 | a << 5 | 31, 0xea000000 | b << 16 | a << 5 | 31,
                             0xab000000 | b << 16 | a << 5 | 3])
        c1, c2 = rng.randrange(14), rng.randrange(14)
        reader = rng.choice([0x54000040 | c2, 0x9a800000 | b << 16 | c2 << 12 | a << 5 | 4, 0x9a1f0000 | b << 16 | a << 5 | 6,
                             0xba400000 | b << 16 | c2 << 12 | a << 5 | rng.randrange(16)])
        # cmp; b.c1 +8; add x9; reader; [b.cond +8]; add x10
        add(([setter, 0x54000040 | c1, 0x91000529, reader, 0x54000040 | c2, 0x9100054a]), 'deferred_flags_successor')
        # countdown loop: subs x11, x11, #1; b.ne loop (self loop), then a flag reader
        add([0xd2800000 | rng.randrange(1, 40) << 5 | 11, 0xf100056b, 0x54ffffe1, reader, 0x9100054a], 'deferred_flags_loop')

    # Calls and returns (predicted through the shadow stack in production
    # mode): nesting, X30 overwritten before RET, BLR, a mismatching return.
    NOP = 0xd503201f
    for _ in range(100):
        add([0x94000004, 0x91000529, 0x14000009, NOP,          # bl f; add x9; b end
             0xa9bf7bfd, 0x94000004, 0xa8c17bfd, 0xd65f03c0, NOP,  # f: stp; bl g; ldp; ret
             0x9100054a, 0xd65f03c0, NOP, NOP], 'call_nested')        # g: add x10; ret
        add([0x10000088, 0xd63f0100, 0x91000529, 0x14000004,   # adr x8, f; blr x8; add x9; b end
             0x9100054a, 0xd65f03c0, NOP, NOP], 'call_blr')
        add([0x94000003, 0x91000529, 0x14000004,              # bl f; add x9; b end
             0x1000005e, 0xd65f03c0, 0x9100054a], 'call_return_mismatch')  # f: adr x30, +8; ret -> skips to add x10

    # Tagged base pointers (top-byte ignore): single and pair accesses, all
    # modes, mixed with ALU uses of the data registers.
    for _ in range(400):
        words = []
        for _ in range(rng.randrange(2, 7)):
            k = rng.randrange(5)
            t, t2 = rng.choice([0, 1, 9, 10, 19, 21, 29, 30]), rng.choice([2, 11, 12, 13, 22, 23])
            if k == 0:
                words.append(0xf9400000 | rng.randrange(8) << 10 | 20 << 5 | t)  # ldr x, [x20, #imm]
            elif k == 1:
                words.append(0xf9000000 | rng.randrange(8) << 10 | 20 << 5 | t)  # str
            elif k == 2:
                words.append(0x28000000 | 2 << 30 | rng.choice([1, 2, 3]) << 23 | rng.randrange(2) << 22 | (rng.choice([-2, 0, 2]) & 127) << 15 | t2 << 10 | 20 << 5 | t)
            elif k == 3:
                words.append(0x38400000 | 0 << 30 | (rng.randrange(-8, 8) & 511) << 12 | rng.choice([0, 1, 3]) << 10 | 20 << 5 | t)  # ldrb unscaled/post/pre
            else:
                words.append(0x8b000000 | t2 << 16 | t << 5 | rng.choice([3, 4, 5]))
        add(words, 'tbi_tagged_base')
        out[-1]['x'][20] = (DATA + 128) | rng.choice([0x5a, 0x01, 0x80, 0xff]) << 56

    # Integer AdvSIMD forms translated natively (translate/int_native.rs), from
    # CoreAnimation's compositing kernels: every size/Q/U, random registers,
    # alone and as the kernel's sequence (so reg reuse across forms is covered).
    def r5():
        return rng.randrange(32)

    def regs(w, m=True):
        return w | r5() | r5() << 5 | (r5() << 16 if m else 0)
    native = []
    for _ in range(60):
        q, u, sz = rng.randrange(2), rng.randrange(2), rng.randrange(4)
        native.append(regs(0x0e209400 | q << 30 | u << 29 | sz << 22))  # MLA/MLS
        for opc in (0, 1, 2, 3, 8, 10, 12):  # three different
            native.append(regs(0x0e200000 | q << 30 | u << 29 | sz << 22 | opc << 12))
        for opc in (2, 6, 18, 20):  # [SU]ADDLP/ADALP, XTN/SQXTUN/SQXTN
            native.append(regs(0x0e200800 | q << 30 | u << 29 | sz << 22 | opc << 12, False))
        for opc in (1, 2, 3, 5, 6, 7):  # permutes
            native.append(regs(0x0e000800 | q << 30 | sz << 22 | opc << 12))
        immh = rng.choice([1, 2, 3, 4, 7, 8, 15])
        immhb = immh << 3 | rng.randrange(8)
        for opc in (0, 0x0a, 0x14):  # [SU]SHR, SHL, [SU]SHLL
            native.append(regs(0x0f000400 | q << 30 | u << 29 | immhb << 16 | opc << 11, False))
    for w in native:
        add([w], 'simd_int_native')
    # (word, Rm is a register): USHLL, USHLL2, UMULL, UMULL2, UADDLP, UADDLP2,
    # MLA, USHR .4s, UZP2 .8h, SHL .8h, SQXTUN
    kernel = [(0x2f08a400, 0), (0x6f08a401, 0), (0x2e60c002, 1), (0x6e60c023, 1), (0x2e602844, 0),
              (0x6e602865, 0), (0x4e609486, 1), (0x6f300447, 0), (0x4e4558e8, 1), (0x4f105509, 0),
              (0x2e612aaa, 0)]
    for _ in range(150):
        k = [(w & ~(0x1f << 5) & ~(0x1f << 16 if rm else 0)) | rng.randrange(8) << 5 | (rng.randrange(8) << 16 if rm else 0)
             for w, rm in kernel]
        add(k, 'simd_int_kernel')

    # FP vector forms translated natively (translate/fpv_native.rs), with
    # lanes weighted to normals, ties, conversion bounds and edges, and the
    # FPCR rounding mode varied (FRINTX/FRINTI use it).
    s_ints = [0x3f000000, 0xbf000000, 0x3fc00000, 0xbfc00000, 0x40200000, 0xc0200000, 0x4effffff, 0x4f000000,
              0xcf000000, 0xceffffff, 0x4f7fffff, 0x4f800000, 0xbf7fffff, 0xbf800000, 0x3f7fffff, 0x80000000]

    def lane32():
        k = rng.randrange(4)
        if k == 0:
            return rng.choice(oracle.S_EDGES)
        if k == 1:
            return rng.choice(s_ints)
        return rng.getrandbits(1) << 31 | rng.randrange(100, 160) << 23 | rng.getrandbits(23)

    def lane64():
        k = rng.randrange(3)
        if k == 0:
            return rng.choice(oracle.D_EDGES)
        return rng.getrandbits(1) << 63 | rng.randrange(900, 1150) << 52 | rng.getrandbits(52)

    def fpv(double):
        if double:
            return lane64() | lane64() << 64
        return sum(lane32() << (32 * i) for i in range(4))
    fp_words = []
    for _ in range(50):
        q, sz = rng.randrange(2), rng.randrange(2)
        sz = sz if q else 0
        for base in (0x0e20cc00, 0x0ea0cc00, 0x0e20e400, 0x2e20e400, 0x2ea0e400,  # FMLA/FMLS, FCMEQ/GE/GT
                     0x0ea0c800, 0x2ea0c800, 0x0ea0d800, 0x2ea0d800, 0x0ea0e800,  # FCM* #0
                     0x0e218800, 0x0e219800, 0x0ea18800, 0x0ea19800, 0x2e219800, 0x2ea19800, 0x2e218800,  # FRINT*
                     0x0ea1b800, 0x2ea1b800):  # FCVTZS/FCVTZU
            fp_words.append((regs(base | q << 30 | sz << 22, base & 0x0e200400 == 0x0e200400), sz))
        for op in (0x1000, 0x5000, 0x9000):  # FMLA/FMLS/FMUL by element, vector and scalar
            h, l, mm = rng.randrange(2), rng.randrange(2), rng.randrange(32)
            for scalar in (0, 1):
                d = rng.randrange(2) if (q or scalar) else 0
                w = (0x5f800000 if scalar else 0x0f800000 | q << 30) | d << 22 | op | h << 11 | (0 if d else l << 21) | mm << 16
                fp_words.append((w | r5() | r5() << 5, d))
    for w, double in fp_words:
        add([w], 'simd_fp_native')
        c = out[-1]
        c['v'] = [fpv(double) for _ in range(32)]
        c['fpcr'] = rng.randrange(4) << 22 if rng.randrange(3) == 0 else 0
    # Second batch (translate/fpv_native.rs, int_native.rs): scalar FP<->int
    # conversions, FMIN/FMAX(NM), DUP, FADDP, FABS/FNEG, [SU]CVTF vector,
    # [SU]SHL by register, [SU]MIN/MAX, SQRDMULH, EXT, REV64.
    d_more = [0x41f0000000000000, 0x41efffffffffffff, 0x41dfffffffc00000, 0x4004000000000000, 0xc004000000000000,
              0x3fe0000000000000, 0xbfe0000000000000, 0xbfefffffffffffff, 0x43dfffffffffffff, 0x43e0000000000000]

    def fpv2(double):
        if double:
            return sum((rng.choice(d_more) if rng.randrange(3) == 0 else lane64()) << (64 * i) for i in range(2))
        return fpv(False)

    def shifts():
        return sum(((rng.randrange(-40, 41) & 0xff) | rng.getrandbits(24) << 8) << (32 * i) for i in range(4))

    def halves():
        return sum(rng.choice([0x8000, 0x7fff, 0x8001, 0xffff, rng.getrandbits(16)]) << (16 * i) for i in range(8))
    more = []
    for _ in range(40):
        q, u, sf, ty = rng.randrange(2), rng.randrange(2), rng.randrange(2), rng.randrange(2)
        more.append((regs(0x1e230000 | sf << 31 | ty << 22, False), 'fp', ty))  # UCVTF
        scale = rng.randrange(1, 64) if sf else rng.randrange(32, 64)
        more.append((regs(0x1e180000 | sf << 31 | ty << 22 | scale << 10, False), 'fp', ty))  # FCVTZS fixed
        for rmode in range(4):
            for opc in (0, 1):
                more.append((regs(0x1e200000 | sf << 31 | ty << 22 | rmode << 19 | opc << 16, False), 'fp', ty))
        for op in (4, 5, 6, 7):
            more.append((regs(0x1e200800 | ty << 22 | op << 12), 'fp', ty))
        imm5 = rng.choice([1, 3, 5, 7, 2, 6, 10, 14, 4, 12, 8, 24])
        more.append((regs(0x5e000400 | imm5 << 16, False), 'fp', 0))
        more.append((regs(0x7e30d800 | ty << 22, False), 'fp', ty))
        sz = ty if q else 0
        more.append((regs(0x0ea0f800 | q << 30 | u << 29 | sz << 22, False), 'fp', sz))
        more.append((regs(0x0e21d800 | q << 30 | u << 29, False), 'fp', 0))
        more.append((regs(0x0ea04400 | q << 30 | u << 29), 'shift', 0))
        for mn in (0, 1):
            more.append((regs(0x0e206400 | q << 30 | u << 29 | rng.randrange(3) << 22 | mn << 11), 'int', 0))
        more.append((regs(0x2e60b400 | q << 30), 'half', 0))
        more.append((0x0f40d000 | q << 30 | rng.randrange(2) << 11 | rng.randrange(2) << 21 | rng.randrange(16) << 16 | r5() | r5() << 5, 'half', 0))
        more.append((regs(0x2e000000 | q << 30 | rng.randrange(16 if q else 8) << 11), 'int', 0))
        more.append((regs(0x0e200800 | q << 30 | rng.randrange(3) << 22, False), 'int', 0))
    for w, vk, ty in more:
        add([w], 'simd_more_native')
        c = out[-1]
        if vk == 'fp':
            c['v'] = [fpv2(ty == 1) for _ in range(32)]
            c['fpcr'] = rng.randrange(4) << 22 if rng.randrange(3) == 0 else 0
        elif vk == 'shift':
            c['v'] = [shifts() for _ in range(32)]
        elif vk == 'half':
            c['v'] = [halves() for _ in range(32)]
    # Sequences over v0-v5 for the V-register cache in translated code: cache
    # aware forms, forms with a slow path, raw writers (MOVI, INS, DUP, lane
    # loads) and non-aware scalar FP, so stale copies would show.
    seq_t = [0x4ea08400, 0x6ea08400, 0x4e609400, 0x6e60c000, 0x2e60c000, 0x4e405800, 0x6f300400,  # ADD/SUB/MLA/UMULL/UZP2/USHR
             0x4f105400, 0x6e612800, 0x2e612800, 0x6e201c00, 0x4ea01c00, 0x4e20cc00, 0x6ea0e400,  # SHL/SQXTUN/EOR/ORR/FMLA/FCMGT
             0x4ea0c800, 0x4e21d800, 0x6f00e400, 0x4f04e400, 0x4e040400, 0x6e0c0400, 0x5e0c0400,  # FCMGT0/SCVTF/MOVI/DUP/INS/DUP s
             0x1e202800, 0x1e212800, 0x4e183c00, 0x6e004000, 0x4ea04400, 0x6e60b400, 0x0e200800]  # FADD s/d, UMOV, EXT, USHL, SQRDMULH, REV64
    for _ in range(200):
        ws = []
        for _ in range(12):
            t = rng.choice(seq_t)
            ws.append(t | rng.randrange(6) | rng.randrange(6) << 5 | (rng.randrange(6) << 16 if t & 0x0e200400 == 0x0e200400 else 0))
        ws.append(0x3dc00280 | rng.randrange(6))  # LDR q, [x20]
        ws.append(0x4e608400 | rng.randrange(6) | rng.randrange(6) << 5 | rng.randrange(6) << 16)
        add(ws, 'simd_vcache_seq')
        out[-1]['v'] = [fpv(False) if i % 2 else halves() for i in range(32)]

    # Loops over v0-v5 for block-local V registers (xmm16-31 on AVX-512):
    # vector ops with direct-State V instructions mixed in (LDR/STR q, scalar
    # FP, lane loads, UMOV), then SUB x9 / CBNZ back to the start, 1-4 times.
    raw_t = [0x3dc00280, 0x3d800280, 0x1e202800, 0x0d409280, 0x0e0c3c00, 0x4e0c1c00]  # LDR q, STR q, FADD s, LD1 lane, UMOV, INS
    for _ in range(200):
        body = []
        for _ in range(rng.randrange(4, 12)):
            if rng.randrange(4) == 0:
                t = rng.choice(raw_t)
                low = rng.randrange(6) if t & 0x3f000000 in (0x3d000000,) else rng.randrange(6) | rng.randrange(6) << 5
                if t in (0x3dc00280, 0x3d800280, 0x0d409280):
                    low = rng.randrange(6)
                if t == 0x0e0c3c00:
                    low = rng.choice([2, 3, 4, 5, 6, 7]) | rng.randrange(6) << 5  # UMOV w2-w7, v.s[1]
                body.append(t | low)
            else:
                t = rng.choice(seq_t[:20])
                body.append(t | rng.randrange(6) | rng.randrange(6) << 5 | (rng.randrange(6) << 16 if t & 0x0e200400 == 0x0e200400 else 0))
        n = len(body)
        body.append(0xd1000529)  # SUB x9, x9, #1
        body.append(0xb5000009 | ((-(n + 1)) & 0x7ffff) << 5)  # CBNZ x9, start
        add(body, 'simd_vloop_seq')
        c = out[-1]
        c['v'] = [fpv(False) if i % 2 else halves() for i in range(32)]
        c['x'][9] = rng.randrange(1, 5)

    for _ in range(100):
        rt = rng.choice([0, 1, 5, 20, 29, 30])
        add([0xd50b7420 | rt], 'dc_zva')
        out[-1]['x'][rt] = DATA + rng.randrange(0, 448)

    # The SwiftUI sequence that exposed a bug: three tagged LDPs and a tagged
    # LDR off x4 (tag in bits 63:62), stores to the stack, register moves.
    swift = [0xa9416497, 0xa942709a, 0xa9432089, 0xa90027e8, 0xf940209b, 0xaa1703e0, 0xaa1303e1,
             0x8b1c0349, 0x8b1b0328]
    for _ in range(100):
        add(list(swift), 'tbi_swiftui_ldp')
        out[-1]['x'][4] = (DATA + 64) | rng.choice([1, 2, 3]) << 62

    # Integer pairs in sequences: random data registers (incl. the base and
    # XZR), offset/pre/post, 32/64-bit and LDPSW, mixed with ALU uses so the
    # registers become block-local in production mode.
    for _ in range(600):
        words = []
        for _ in range(rng.randrange(3, 9)):
            k = rng.randrange(4)
            if k < 3:
                opc = rng.choice([0, 1, 2])
                load = rng.randrange(2) if opc != 1 else 1
                mode = rng.choice([1, 2, 3])
                base = rng.choice([20, 20, 20, 31])
                imm = rng.choice([-4, -2, 0, 1, 2, 3])
                t, t2 = rng.randrange(32), rng.randrange(32)
                if load and t == t2:
                    t2 = (t + 1) % 32
                if mode != 2 and base != 31 and (t == base or t2 == base):
                    t = rng.choice([0, 9, 10, 11])
                    t2 = rng.choice([12, 13, 19])
                words.append(0x28000000 | opc << 30 | mode << 23 | load << 22 | (imm & 127) << 15 | t2 << 10 | base << 5 | t)
            else:
                d, n, m = rng.choice([0, 1, 9, 10, 11, 12, 13, 19, 21]), rng.choice([0, 1, 9, 10, 11, 12, 13, 19, 21]), rng.choice([0, 1, 9, 10, 11, 12, 13, 19, 21])
                words.append(0x8b000000 | m << 16 | n << 5 | d)
        add(words, 'pair_sequences')

    # Flag fusion sequences: setter followed by consumer, and setter, store, consumer.
    for _ in range(400):
        a, b = rng.randrange(31), rng.randrange(31)
        setter = rng.choice([0xeb000000 | b << 16 | a << 5 | 31, 0x6b000000 | b << 16 | a << 5 | 31,
                             0xea000000 | b << 16 | a << 5 | 31, 0xf1000000 | rng.randrange(4096) << 10 | a << 5 | 31,
                             0xab000000 | b << 16 | a << 5 | 3, 0x2b000000 | b << 16 | a << 5 | 3])
        cond = rng.randrange(14)
        consumer = rng.choice([0x9a800000 | b << 16 | cond << 12 | a << 5 | 4, 0x1a9f07e0 | (cond ^ 1) << 12 | 5,
                               0xba400000 | b << 16 | cond << 12 | a << 5 | rng.randrange(16), 0x9a1f0000 | b << 16 | a << 5 | 6,
                               0xda1f0000 | b << 16 | a << 5 | 6])
        mid = rng.choice([[], [0xf9000a83], [0xd2800000 | rng.randrange(65536) << 5 | 7], [0xaa0103e8]])
        add([setter] + mid + [consumer, 0x54000040 | rng.randrange(14), 0x91000400 | 9 << 5 | 9], 'flag_fusion_sequences')


def corpus(seed, per_group):
    rng = random.Random(seed)
    out = []
    for kind, value, mask, fix in GROUPS:
        for _ in range(per_group):
            w = rand_in(rng, value, mask)
            if fix:
                w = fix(w)
            if kind == 'lse_atomic' and w >> 30 != 3 and (w >> 15) & 1 == 0 and (w >> 12) & 7 in (4, 5):
                # Unicorn 2.1.4 (QEMU 5.0) compares narrow LDSMAX/LDSMIN unsigned;
                # make it a 64-bit op so the reference is right.
                w |= 3 << 30
            out.append(base_case(rng, [w], kind))
    special_cases(rng, out)
    return out


def run_unicorn(c):
    mu = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
    mu.ctl_set_cpu_model(arm.UC_CPU_ARM64_MAX)
    mu.mem_map(oracle.BASE, 0x10000)
    mu.mem_map(DATA, 0x1000)
    mu.mem_map(oracle.STACK, 1024 * 1024)
    mu.mem_write(oracle.BASE, struct.pack('<' + 'I' * len(c['words']), *c['words']))
    mu.mem_write(DATA, c['data'])
    mu.mem_write(oracle.STACK, c['stack'])
    for i, value in enumerate(c['x']):
        mu.reg_write(getattr(arm, 'UC_ARM64_REG_X' + str(i)), value)
    mu.reg_write(arm.UC_ARM64_REG_SP, c['sp'])
    mu.reg_write(arm.UC_ARM64_REG_NZCV, c['nzcv'])
    for i, value in enumerate(c['v']):
        mu.reg_write(arm.UC_ARM64_REG_Q0 + i, value)
    mu.reg_write(arm.UC_ARM64_REG_FPCR, c['fpcr'])
    mu.reg_write(arm.UC_ARM64_REG_FPSR, c['fpsr'])
    count = 0
    stopped = False

    def hook(uc, address, size, _):
        nonlocal count
        count += 1

    def trap(uc, number, _):
        nonlocal stopped
        if number != 2:
            raise RuntimeError('trap %d' % number)
        stopped = True
        uc.emu_stop()
    mu.hook_add(UC_HOOK_CODE, hook)
    mu.hook_add(UC_HOOK_INTR, trap)
    try:
        mu.emu_start(oracle.BASE, oracle.BASE + len(c['words']) * 4, count=1000)
    except (UcError, RuntimeError):
        return None
    if not stopped:
        return None
    return dict(x=[mu.reg_read(getattr(arm, 'UC_ARM64_REG_X' + str(i))) for i in range(31)], sp=mu.reg_read(arm.UC_ARM64_REG_SP),
                nzcv=mu.reg_read(arm.UC_ARM64_REG_NZCV),
                v=b''.join(mu.reg_read(arm.UC_ARM64_REG_Q0 + i).to_bytes(16, 'little') for i in range(32)).hex(),
                fpcr=mu.reg_read(arm.UC_ARM64_REG_FPCR), fpsr=mu.reg_read(arm.UC_ARM64_REG_FPSR), pc=mu.reg_read(arm.UC_ARM64_REG_PC),
                instructions=count, data=bytes(mu.mem_read(DATA, 512)).hex(), stack=bytes(mu.mem_read(oracle.STACK, 4096)).hex())


# Encodings xjit deliberately leaves unimplemented (see docs/xjit.md): FCMLA and
# FCADD (FEAT_FCMA), FMLAL/FMLSL (FEAT_FHM); none were seen in the framework
# profile's hot paths. They must fail as Undefined (never silently wrong).
UNIMPLEMENTED = [
    (0x2e00c400, 0xbf20e400), (0x2e00e400, 0xbf20ec00), (0x2f001000, 0xbf009400),
    (0x0e20ec00, 0xbf60fc00), (0x0ea0ec00, 0xbfe0fc00), (0x2e20cc00, 0xbf60fc00),
    (0x0f800000, 0xbfc0b400), (0x2f808000, 0xbfc0b400),
    (0xce400000, 0xffe08000),  # SM3SS1 (FEAT_SM3)
]
# Unallocated in the Arm ARM but accepted by Unicorn: modified immediate o2=1, op=1.
UNALLOCATED = [(0x2f000c00, 0xbff80c00)]


def worker():
    """Evaluate cases from stdin (JSON lines) in Unicorn; one result per line."""
    for line in sys.stdin:
        c = json.loads(line)
        c['data'] = bytes.fromhex(c['data'])
        c['stack'] = bytes.fromhex(c['stack'])
        print(json.dumps(run_unicorn(c)), flush=True)


def evaluate(cases):
    """Run Unicorn in child processes; a case that crashes Unicorn (QEMU
    assertion) is isolated by bisection and dropped."""
    def enc(c):
        d = dict(c)
        d['data'] = c['data'].hex()
        d['stack'] = c['stack'].hex()
        return json.dumps(d)

    def chunk(cs):
        if not cs:
            return []
        r = subprocess.run([sys.executable, __file__, '--worker'], input='\n'.join(enc(c) for c in cs) + '\n',
                           capture_output=True, text=True)
        lines = r.stdout.splitlines()
        if r.returncode == 0 and len(lines) == len(cs):
            return [json.loads(x) for x in lines]
        if len(cs) == 1:
            return ['crash']
        done = [json.loads(x) for x in lines]
        return done + chunk(cs[len(done):len(done) + 1]) + chunk(cs[len(done) + 1:])
    out = []
    for i in range(0, len(cases), 500):
        out.extend(chunk(cases[i:i + 500]))
    return out


def main():
    if len(sys.argv) > 1 and sys.argv[1] == '--worker':
        return worker()
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary', default='target/release/examples/oracle_batch')
    p.add_argument('--engine', default='xjit')
    p.add_argument('--per-group', type=int, default=400)
    p.add_argument('--seed', type=int, default=0x5ab1e)
    p.add_argument('--output', type=Path, default=Path('artifacts/xjit-oracle.json'))
    p.add_argument('--only', default='')
    p.add_argument('--self-check', default='', help='reference engine instead of Unicorn (e.g. xjit-interp), for what Unicorn lacks (TBI)')
    o = p.parse_args()
    started = time.monotonic()
    cases = [c for c in corpus(o.seed, o.per_group) if not o.only or c['kind'].startswith(o.only)]
    expected = []
    kept = []
    dropped = {}
    def model_fixups(c, e):
        """Known Unicorn 2.1.4 errors replaced by an independent Python model."""
        w = c['words'][0]
        if w & 0xbf3ffc00 == 0x0e20b800 and (w >> 22) & 3 < 3 and e:
            # ABS (vector): Unicorn returns NOT(x) for some negative lanes.
            q, size, d, n = (w >> 30) & 1, (w >> 22) & 3, w & 31, (w >> 5) & 31
            es = 8 << size
            src = c['v'][n]
            out = 0
            for i in range((128 if q else 64) // es):
                x = (src >> (i * es)) & ((1 << es) - 1)
                if x >> (es - 1):
                    x = (1 << es) - x
                out |= (x & ((1 << es) - 1)) << (i * es)
            v = bytearray(bytes.fromhex(e['v']))
            v[16 * d:16 * d + 16] = out.to_bytes(16, 'little')
            e['v'] = v.hex()
        return e
    def classify(c):
        w = c['words'][0]
        if any(w & m == v for v, m in UNALLOCATED):
            return 'unallocated'
        if any(w & m == v for v, m in UNIMPLEMENTED):
            return 'unimplemented'
        return None
    unimplemented = {}
    cases = [c for c in cases if classify(c) != 'unallocated']
    if o.self_check:
        evaluated = [dict(x=None)] * len(cases)  # filled from the reference engine below
    else:
        evaluated = [model_fixups(c, e) if isinstance(e, dict) else e for c, e in zip(cases, evaluate(cases))]
    for c, e in zip(cases, evaluated):
        if e is None or e == 'crash':
            key = c['kind'] + (' (unicorn crash)' if e == 'crash' else '')
            dropped[key] = dropped.get(key, 0) + 1
            continue
        kept.append(c)
        expected.append(e)
    payload = bytearray(b'SABLE002' + struct.pack('<I', len(kept)))
    for c in kept:
        payload.extend(struct.pack('<I33Q', len(c['words']), *c['x'], c['sp'], c['nzcv']) + oracle.vbytes(c) +
                       struct.pack('<2Q', c['fpcr'], c['fpsr']) + struct.pack('<' + 'I' * len(c['words']), *c['words']) + c['data'] + c['stack'])
    if o.self_check:
        rr = subprocess.run([o.binary, o.self_check], input=bytes(payload), capture_output=True, timeout=3600)
        expected = [json.loads(line) for line in rr.stdout.splitlines()]
        for x in expected:
            x.pop('id')
    r = subprocess.run([o.binary, o.engine], input=bytes(payload), capture_output=True, timeout=3600)
    if r.returncode:
        done = len(r.stdout.splitlines())
        bad = kept[done]
        o.output.parent.mkdir(parents=True, exist_ok=True)
        o.output.with_suffix('.crash.json').write_text(json.dumps(dict(case=done, kind=bad['kind'], words=[hex(w) for w in bad['words']], x=bad['x']), indent=1))
        raise RuntimeError(f"engine crashed (rc {r.returncode}) at case {done} {bad['kind']} {[hex(w) for w in bad['words']]}: " + r.stderr.decode()[-1500:])
    actual = [json.loads(line) for line in r.stdout.splitlines()]
    assert len(actual) == len(kept)
    passed, failed, failures = {}, {}, []
    for c, e, a in zip(kept, expected, actual):
        a.pop('id')
        if o.engine == 'xjit-perf' or o.self_check:
            e = dict(e)
            e.pop('instructions', None)
            a.pop('instructions', None)
        if a == e:
            passed[c['kind']] = passed.get(c['kind'], 0) + 1
            continue
        if classify(c) == 'unimplemented' and 'error' in a and 'Undefined' in a['error']:
            unimplemented[c['kind']] = unimplemented.get(c['kind'], 0) + 1
            continue
        failed[c['kind']] = failed.get(c['kind'], 0) + 1
        diff = [k for k in e if a.get(k) != e[k]] if 'error' not in a else ['error: ' + a['error']]
        detail = {}
        if 'error' not in a:
            for k in diff:
                if k == 'x':
                    detail['x'] = {i: [hex(c['x'][i]), hex(a['x'][i]), hex(e['x'][i])] for i in range(31) if a['x'][i] != e['x'][i]}
                elif k in ('v', 'data', 'stack'):
                    A, B = bytes.fromhex(a[k]), bytes.fromhex(e[k])
                    init = b''.join(v.to_bytes(16, 'little') for v in c['v']) if k == 'v' else c[k]
                    step = 16 if k == 'v' else 8
                    detail[k] = {i // step: [init[i:i + step][::-1].hex(), A[i:i + step][::-1].hex(), B[i:i + step][::-1].hex()]
                                 for i in range(0, len(A), step) if A[i:i + step] != B[i:i + step]}
                else:
                    detail[k] = [hex(a[k]), hex(e[k])]
        failures.append(dict(kind=c['kind'], words=[hex(w) for w in c['words'][:-1]], fields=diff, detail=detail))
    summary = dict(oracle='Unicorn (cpu max)', engine=o.engine, seed=o.seed, cases=len(kept), passed=sum(passed.values()),
                   failed=sum(failed.values()), dropped_undefined_in_unicorn=dropped, passed_by_kind=passed,
                   failed_by_kind=failed, unimplemented_undefined=unimplemented, elapsed_seconds=round(time.monotonic() - started, 1))
    o.output.parent.mkdir(parents=True, exist_ok=True)
    o.output.write_text(json.dumps(summary, indent=2) + '\n')
    o.output.with_suffix('.failures.json').write_text(json.dumps(failures, indent=1) + '\n')
    print(json.dumps({k: summary[k] for k in ('engine', 'cases', 'passed', 'failed', 'failed_by_kind', 'unimplemented_undefined')}))
    sys.exit(1 if failures else 0)


if __name__ == '__main__':
    main()
