//! Native x86 (SSE4.1) translations of integer AdvSIMD forms that image code
//! runs per pixel: shift by immediate (SSHR/USHR/SHL/[SU]SHLL), three
//! different ([SU]ADDL/W, [SU]SUBL/W, [SU]MULL, [SU]MLAL/MLSL), pairwise
//! long add ([SU]ADDLP/[SU]ADALP), MLA/MLS, and permutes (UZP/ZIP/TRN).
//! None of these touch NZCV or FPSR. Forms SSE has no direct match for (byte
//! arithmetic shifts, 64-bit SSHR, narrowing) stay in the helper.
use super::*;

const P66: Option<u8> = Some(0x66);
const X0: u8 = 0;
const X1: u8 = 1;
const X2: u8 = 2;

fn vlane(n: u32, byte: u32) -> Mem {
    Mem::base(RBP, OFF_V + 16 * n as i32 + byte as i32)
}

/// PADD / PSUB / PMUL opcodes by element size (1 = 16, 2 = 32, 3 = 64 bits).
fn padd(s: u32) -> &'static [u8] {
    [&[0xfc][..], &[0xfd], &[0xfe], &[0xd4]][s as usize]
}
fn psub(s: u32) -> &'static [u8] {
    [&[0xf8][..], &[0xf9], &[0xfa], &[0xfb]][s as usize]
}

impl Tr<'_> {
    pub(super) fn int_native(&mut self, w: u32) -> bool {
        if w & 0x9f20_fc00 == 0x0e20_4400
            && (w >> 22) & 3 == 2
            && std::is_x86_feature_detected!("avx2")
        {
            return self.shl_reg(w); // SSHL/USHL .2s/.4s
        }
        if w & 0x9f20_f400 == 0x0e20_6400 {
            return self.minmax(w);
        }
        if w & 0xbf20_fc00 == 0x2e20_b400 && (w >> 22) & 3 == 1 {
            return self.sqrdmulh(w, None);
        }
        if w & 0xbfc0_f400 == 0x0f40_d000 {
            // SQRDMULH (by element) .4h/.8h: index H:L:M, Vm 0-15
            let idx = (w >> 11) & 1 | ((w >> 21) & 1) << 1;
            let idx = (idx & 1) << 2 | (idx >> 1) << 1 | (w >> 20) & 1;
            return self.sqrdmulh(w, Some(idx));
        }
        if w & 0xbfe0_8400 == 0x2e00_0000 {
            return self.ext(w);
        }
        if w & 0xbf3f_fc00 == 0x0e20_0800 {
            return self.rev64(w);
        }
        if w & 0x9f20_fc00 == 0x0e20_9400 {
            return self.mla(w);
        }
        if w & 0x9f80_0400 == 0x0f00_0400 && (w >> 19) & 15 != 0 {
            return self.shift_imm(w);
        }
        if w & 0x9f20_0c00 == 0x0e20_0000 {
            return self.three_diff(w);
        }
        if w & 0x9f3e_0c00 == 0x0e20_0800 {
            let opcode = (w >> 12) & 31;
            if opcode == 18 || opcode == 20 {
                return self.narrow(w);
            }
            return self.pairwise_long(w);
        }
        if w & 0xbf20_8c00 == 0x0e00_0800 {
            return self.permute(w);
        }
        false
    }

    fn vld(&mut self, x: u8, n: u32) {
        self.a.movdqu_load(x, vreg(n));
    }
    fn vst(&mut self, d: u32, x: u8, q: bool) {
        if q {
            self.a.movdqu_store(vreg(d), x);
        } else {
            self.a.movq_store(vreg(d), x);
            self.a.mov_mi32(true, vlane(d, 8), 0);
        }
    }
    /// x = 128-bit constant (clobbers RAX).
    fn vconst(&mut self, x: u8, lo: u64, hi: u64) {
        self.a.mov_ri(RAX, lo);
        self.a.movq_xr(x, RAX);
        self.a.mov_ri(RAX, hi);
        self.a.sse_w_imm(P66, &[0x3a, 0x22], x, Rm::Reg(RAX), 1); // PINSRQ
    }
    /// x = the low (or high) 64 bits of Vn, each element widened from size `s`.
    fn widen(&mut self, x: u8, n: u32, high: bool, s: u32, signed: bool) {
        let op = match (s, signed) {
            (0, false) => 0x30,
            (1, false) => 0x33,
            (2, false) => 0x35,
            (0, true) => 0x20,
            (1, true) => 0x23,
            _ => 0x25,
        };
        self.a.sse(
            P66,
            &[0x38, op],
            x,
            Rm::Mem(vlane(n, if high { 8 } else { 0 })),
        );
    }
    /// Shift each element of size `s` (1..3) of x by an immediate: /2 logical
    /// right, /4 arithmetic right, /6 left.
    fn pshift(&mut self, x: u8, s: u32, ext: u8, sh: u32) {
        let op = [0x71, 0x72, 0x73][s as usize - 1];
        self.a
            .sse_imm(P66, &[op], ext, Rm::Reg(x), sh.min(255) as u8);
    }

    /// VEX.128.66.0F38.W0 op: x = vvvv op rm (all xmm 0-7).
    fn vex38(&mut self, op: u8, x: u8, vvvv: u8, rm: u8) {
        self.a.bytes(&[
            0xc4,
            0xe2,
            ((!vvvv & 15) << 3) | 0x01,
            op,
            0xc0 | (x << 3) | rm,
        ]);
    }

    /// SSHL/USHL by register (.2s/.4s): the signed low byte of each Vm lane
    /// shifts left, or right when negative; counts past the width give 0
    /// (or the sign for SSHL), as VPSLLVD/VPSRLVD/VPSRAVD do.
    fn shl_reg(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        const X3: u8 = 3;
        const X4: u8 = 4;
        const X5: u8 = 5;
        self.vld(X0, n);
        self.vld(X1, m);
        self.pshift(X1, 2, 6, 24);
        self.pshift(X1, 2, 4, 24); // X1 = signed shift
        self.a.sse(P66, &[0xef], X3, Rm::Reg(X3));
        self.a.sse(P66, &[0xfa], X3, Rm::Reg(X1)); // X3 = -shift
        self.vex38(0x47, X2, X0, X1); // left
        self.vex38(if u { 0x45 } else { 0x46 }, X4, X0, X3); // right
        self.a.sse(P66, &[0xef], X5, Rm::Reg(X5));
        self.a.sse(P66, &[0x66], X5, Rm::Reg(X1)); // X5 = shift < 0
        self.a.sse(P66, &[0xdb], X4, Rm::Reg(X5));
        self.a.sse(P66, &[0xdf], X5, Rm::Reg(X2)); // ~mask & left
        self.a.sse(P66, &[0xeb], X4, Rm::Reg(X5));
        self.vst(d, X4, q);
        true
    }

    /// SMAX/UMAX/SMIN/UMIN (vector), 8/16/32-bit lanes.
    fn minmax(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let s = (w >> 22) & 3;
        let min = (w >> 11) & 1 == 1;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        let op: &[u8] = match (min, u, s) {
            (false, false, 0) => &[0x38, 0x3c],
            (false, false, 1) => &[0xee],
            (false, false, 2) => &[0x38, 0x3d],
            (false, true, 0) => &[0xde],
            (false, true, 1) => &[0x38, 0x3e],
            (false, true, 2) => &[0x38, 0x3f],
            (true, false, 0) => &[0x38, 0x38],
            (true, false, 1) => &[0xea],
            (true, false, 2) => &[0x38, 0x39],
            (true, true, 0) => &[0xda],
            (true, true, 1) => &[0x38, 0x3a],
            (true, true, 2) => &[0x38, 0x3b],
            _ => return false,
        };
        self.vld(X0, n);
        self.a.sse(P66, op, X0, Rm::Mem(vreg(m)));
        self.vst(d, X0, q);
        true
    }

    /// SQRDMULH .4h/.8h (vector or by element): PMULHRSW is (a*b + 2^14) >> 15,
    /// the same value; it wraps only for -32768 * -32768, where Arm saturates
    /// and sets QC, so a 0x8000 lane takes the helper.
    fn sqrdmulh(&mut self, w: u32, elem: Option<u32>) -> bool {
        let q = w & (1 << 30) != 0;
        let (d, n) = (w & 31, (w >> 5) & 31);
        self.with_slow(|t| {
            if q {
                t.vld(X0, n);
            } else {
                t.a.movq_load(X0, vreg(n));
            }
            match elem {
                None => {
                    let m = (w >> 16) & 31;
                    if q {
                        t.vld(X1, m);
                    } else {
                        t.a.movq_load(X1, vreg(m));
                    }
                }
                Some(i) => {
                    let m = (w >> 16) & 15;
                    t.a.movzx16_rm(RAX, Rm::Mem(vlane(m, 2 * i)));
                    t.a.movd_xr(X1, RAX);
                    t.a.sse_imm(Some(0xf2), &[0x70], X1, Rm::Reg(X1), 0); // PSHUFLW
                    t.a.sse(P66, &[0x6c], X1, Rm::Reg(X1)); // PUNPCKLQDQ
                }
            }
            t.a.sse(P66, &[0x38, 0x0b], X0, Rm::Reg(X1)); // PMULHRSW
            t.vconst(X2, 0x8000_8000_8000_8000, 0x8000_8000_8000_8000);
            t.a.sse(P66, &[0x75], X2, Rm::Reg(X0)); // PCMPEQW
            t.a.sse(P66, &[0xd7], RAX, Rm::Reg(X2));
            t.a.test_rr(false, RAX, RAX);
            let j = t.a.jcc32(cc::NE);
            t.vst(d, X0, q);
            vec![j]
        });
        true
    }

    /// EXT: bytes imm4.. of Vm:Vn.
    fn ext(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let imm4 = (w >> 11) & 15;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        if !q && imm4 >= 8 {
            return false;
        }
        if q {
            self.vld(X0, m);
            self.a
                .sse_imm(P66, &[0x3a, 0x0f], X0, Rm::Mem(vreg(n)), imm4 as u8); // PALIGNR
        } else {
            self.a.movq_load(X0, vreg(n));
            self.a.movq_load(X1, vreg(m));
            self.a.sse(P66, &[0x6c], X0, Rm::Reg(X1)); // n_lo | m_lo << 64
            self.a.sse_imm(P66, &[0x73], 3, Rm::Reg(X0), imm4 as u8); // PSRLDQ
        }
        self.vst(d, X0, q);
        true
    }

    /// REV64: reverse the elements within each doubleword.
    fn rev64(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let s = (w >> 22) & 3;
        let (d, n) = (w & 31, (w >> 5) & 31);
        if s == 3 {
            return false;
        }
        let eb = 1usize << s;
        let mut mask = [0u8; 16];
        for (i, b) in mask.iter_mut().enumerate() {
            let (dw, off) = (i / 8, i % 8);
            let (e, k) = (off / eb, off % eb);
            *b = (dw * 8 + (8 / eb - 1 - e) * eb + k) as u8;
        }
        let half = |h: usize| u64::from_le_bytes(mask[h * 8..h * 8 + 8].try_into().unwrap());
        self.vld(X0, n);
        self.vconst(X1, half(0), half(1));
        self.a.pshufb(X0, Rm::Reg(X1));
        self.vst(d, X0, q);
        true
    }

    fn mla(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let size = (w >> 22) & 3;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        let mul: &[u8] = match size {
            1 => &[0xd5],
            2 => &[0x38, 0x40],
            _ => return false,
        };
        self.vld(X0, n);
        self.a.sse(P66, mul, X0, Rm::Mem(vreg(m)));
        self.vld(X1, d);
        let op = if u { psub(size) } else { padd(size) };
        self.a.sse(P66, op, X1, Rm::Reg(X0));
        self.vst(d, X1, q);
        true
    }

    fn shift_imm(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let immh = (w >> 19) & 15;
        let immhb = (w >> 16) & 127;
        let opcode = (w >> 11) & 31;
        let (d, n) = (w & 31, (w >> 5) & 31);
        let s = 31 - immh.leading_zeros();
        let esize = 8u32 << s;
        if s == 3 && !q {
            return false;
        }
        match (opcode, u) {
            (0, _) => {
                // SSHR / USHR #sh, sh in 1..=esize
                let sh = 2 * esize - immhb;
                self.vld(X0, n);
                if s == 0 {
                    if !u {
                        return false;
                    }
                    self.pshift(X0, 1, 2, sh);
                    let b = (0xffu64 >> sh) * 0x0101_0101_0101_0101;
                    self.vconst(X1, b, b);
                    self.a.sse(P66, &[0xdb], X0, Rm::Reg(X1));
                } else if u {
                    self.pshift(X0, s, 2, sh);
                } else {
                    if s == 3 {
                        return false;
                    }
                    self.pshift(X0, s, 4, sh.min(esize - 1));
                }
                self.vst(d, X0, q);
            }
            (0x0a, false) => {
                // SHL #sh, sh in 0..esize
                let sh = immhb - esize;
                self.vld(X0, n);
                if s == 0 {
                    self.pshift(X0, 1, 6, sh);
                    let b = ((0xffu64 << sh) & 0xff) * 0x0101_0101_0101_0101;
                    self.vconst(X1, b, b);
                    self.a.sse(P66, &[0xdb], X0, Rm::Reg(X1));
                } else {
                    self.pshift(X0, s, 6, sh);
                }
                self.vst(d, X0, q);
            }
            (0x14, _) => {
                // SSHLL / USHLL (and SXTL / UXTL), 2 = upper half
                if s == 3 {
                    return false;
                }
                let sh = immhb - esize;
                self.widen(X0, n, q, s, !u);
                if sh != 0 {
                    self.pshift(X0, s + 1, 6, sh);
                }
                self.vst(d, X0, true);
            }
            _ => return false,
        }
        true
    }

    fn three_diff(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let s = (w >> 22) & 3;
        let opcode = (w >> 12) & 15;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        if s == 3 || !matches!(opcode, 0 | 1 | 2 | 3 | 8 | 10 | 12) {
            return false;
        }
        let ws = s + 1;
        if matches!(opcode, 1 | 3) {
            self.vld(X0, n);
        } else {
            self.widen(X0, n, q, s, !u);
        }
        self.widen(X1, m, q, s, !u);
        match opcode {
            0 | 1 => self.a.sse(P66, padd(ws), X0, Rm::Reg(X1)),
            2 | 3 => self.a.sse(P66, psub(ws), X0, Rm::Reg(X1)),
            _ => {
                let mul: &[u8] = match (ws, u) {
                    (1, _) => &[0xd5],
                    (2, _) => &[0x38, 0x40],
                    (_, true) => &[0xf4],
                    _ => &[0x38, 0x28],
                };
                self.a.sse(P66, mul, X0, Rm::Reg(X1));
                if opcode != 12 {
                    self.vld(X1, d);
                    let op = if opcode == 8 { padd(ws) } else { psub(ws) };
                    self.a.sse(P66, op, X1, Rm::Reg(X0));
                    self.vst(d, X1, true);
                    return true;
                }
            }
        }
        self.vst(d, X0, true);
        true
    }

    fn pairwise_long(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let s = (w >> 22) & 3;
        let opcode = (w >> 12) & 31;
        let (d, n) = (w & 31, (w >> 5) & 31);
        if !matches!(opcode, 2 | 6) || s == 3 || (s == 2 && !u) {
            return false;
        }
        self.vld(X0, n);
        match s {
            0 => {
                // PMADDUBSW: unsigned bytes of dst x signed bytes of src
                self.vconst(X1, 0x0101_0101_0101_0101, 0x0101_0101_0101_0101);
                if u {
                    self.a.sse(P66, &[0x38, 0x04], X0, Rm::Reg(X1));
                } else {
                    self.a.sse(P66, &[0x38, 0x04], X1, Rm::Reg(X0));
                    self.a.sse(P66, &[0x6f], X0, Rm::Reg(X1));
                }
            }
            1 if !u => {
                self.vconst(X1, 0x0001_0001_0001_0001, 0x0001_0001_0001_0001);
                self.a.sse(P66, &[0xf5], X0, Rm::Reg(X1)); // PMADDWD
            }
            _ => {
                let half = 8 << s;
                self.a.sse(P66, &[0x6f], X1, Rm::Reg(X0));
                self.pshift(X1, s + 1, 2, half);
                self.pshift(X0, s + 1, 6, half);
                self.pshift(X0, s + 1, 2, half);
                self.a.sse(P66, padd(s + 1), X0, Rm::Reg(X1));
            }
        }
        if opcode == 6 {
            self.vld(X1, d);
            self.a.sse(P66, padd(s + 1), X0, Rm::Reg(X1));
        }
        self.vst(d, X0, q);
        true
    }

    /// XTN, SQXTUN, SQXTN (and the "2" forms writing the upper half).
    fn narrow(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let s = (w >> 22) & 3;
        let opcode = (w >> 12) & 31;
        let (d, n) = (w & 31, (w >> 5) & 31);
        if s == 3 {
            return false;
        }
        self.vld(X0, n);
        if opcode == 18 && !u {
            // XTN: keep the low half of each element
            let eb = 1usize << s;
            let mut mask = [0x80u8; 16];
            for i in 0..8 / eb {
                for b in 0..eb {
                    mask[i * eb + b] = (i * 2 * eb + b) as u8;
                }
            }
            let lo = u64::from_le_bytes(mask[..8].try_into().unwrap());
            self.vconst(X1, lo, u64::MAX);
            self.a.pshufb(X0, Rm::Reg(X1));
        } else {
            // SQXTUN (u, 18) or SQXTN (!u, 20): saturate, then QC if any
            // element changed (widening the result back differs)
            let (pack, wid): (&[u8], u8) = match (opcode, u, s) {
                (18, true, 0) => (&[0x67], 0x30),
                (18, true, 1) => (&[0x38, 0x2b], 0x33),
                (20, false, 0) => (&[0x63], 0x20),
                (20, false, 1) => (&[0x6b], 0x23),
                _ => return false,
            };
            self.a.sse(P66, &[0x6f], X2, Rm::Reg(X0));
            self.a.sse(P66, pack, X0, Rm::Reg(X0));
            self.a.sse(P66, &[0x38, wid], X1, Rm::Reg(X0));
            let eq: &[u8] = if s == 0 { &[0x75] } else { &[0x76] };
            self.a.sse(P66, eq, X1, Rm::Reg(X2));
            self.a.sse(P66, &[0xd7], RAX, Rm::Reg(X1)); // PMOVMSKB
            self.a.alu_ri(Alu::Cmp, false, RAX, 0xffff);
            let same = self.a.jcc8(cc::E);
            self.a.mov_ri(RAX, 1 << 27);
            self.a.alu_mr(Alu::Or, true, Mem::base(RBP, OFF_FPSR), RAX);
            let here = self.a.len();
            self.a.patch8(same, here);
        }
        if q {
            self.a.movq_store(vlane(d, 8), X0);
        } else {
            self.vst(d, X0, false);
        }
        true
    }

    fn permute(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let s = (w >> 22) & 3;
        let opc = (w >> 12) & 7;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        if (s == 3 && !q) || opc == 0 || opc == 4 {
            return false;
        }
        let eb = 1usize << s;
        let elems = (if q { 16 } else { 8 }) / eb;
        let part = (opc >> 2) as usize;
        // (source register, element) of each result element: 0 = n, 1 = m
        let src = |i: usize| -> (usize, usize) {
            match opc & 3 {
                1 => {
                    let k = 2 * i + part;
                    (k / elems, k % elems)
                }
                2 => (i & 1, (i & !1) + part),
                _ => (i & 1, part * elems / 2 + i / 2),
            }
        };
        let mut masks = [[0x80u8; 16]; 2];
        for i in 0..elems {
            let (r, e) = src(i);
            for b in 0..eb {
                masks[r][i * eb + b] = (e * eb + b) as u8;
            }
        }
        let half =
            |m: &[u8; 16], h: usize| u64::from_le_bytes(m[h * 8..h * 8 + 8].try_into().unwrap());
        self.vld(X0, n);
        self.vconst(X2, half(&masks[0], 0), half(&masks[0], 1));
        self.a.pshufb(X0, Rm::Reg(X2));
        self.vld(X1, m);
        self.vconst(X2, half(&masks[1], 0), half(&masks[1], 1));
        self.a.pshufb(X1, Rm::Reg(X2));
        self.a.sse(P66, &[0xeb], X0, Rm::Reg(X1));
        self.vst(d, X0, q);
        true
    }
}
