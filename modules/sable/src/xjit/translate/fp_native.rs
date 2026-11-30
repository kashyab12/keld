//! Native x86 translations of the FP/AdvSIMD forms the frameworks use most
//! (docs/xjit.md, coverage tier 2): register and lane moves, MOVI, DUP, INS,
//! UMOV/SMOV, FMOV, vector logic/add/sub/compare/multiply, scalar and vector
//! FP arithmetic, FCMP, FCSEL, conversions and fused multiply-add.
//!
//! IEEE results match Arm for non-NaN values (same rounding, FZ = 0). Any NaN
//! result, and out-of-range FP->int conversion, takes a slow path through the
//! exact helper interpreter, so Arm NaN propagation and saturation are kept.
//! FPSR cumulative flags come from MXCSR, folded at every exit and helper call.
use super::*;

const PF2: Option<u8> = Some(0xf2);
const PF3: Option<u8> = Some(0xf3);
const P66: Option<u8> = Some(0x66);
const X0: u8 = 0;
const X1: u8 = 1;
const X2: u8 = 2;

fn vlane(n: u32, byte: u32) -> Mem {
    assert!(
        !vreg_resident(),
        "xjit: direct State V lane access in a V-register-resident instruction"
    );
    Mem::base(RBP, OFF_V + 16 * n as i32 + byte as i32)
}

impl Tr<'_> {
    pub(super) fn vc_of(&self, n: u32) -> Option<u8> {
        let c = self.vc[n as usize];
        (c != 0xff).then_some(c)
    }
    /// Vd was written other than through vstore: forget its cached copy.
    pub(super) fn vc_drop(&mut self, n: u32) {
        self.vc[n as usize] = 0xff;
    }
    fn vc_alloc(&mut self, n: u32) -> u8 {
        if let Some(c) = self.vc_of(n) {
            return c;
        }
        let c = 8 + self.vc_rr;
        self.vc_rr = (self.vc_rr + 1) % 8;
        for e in self.vc.iter_mut() {
            if *e == c {
                *e = 0xff;
            }
        }
        self.vc[n as usize] = c;
        c
    }
    /// Pass 1: count a use of Vn through the accessors.
    fn vnote(&mut self, n: u32, write: bool) {
        let n = n as usize;
        if self.vuses[n] == 0 && !write {
            self.vread_first |= 1 << n;
        }
        self.vuses[n] = self.vuses[n].saturating_add(1);
        self.use_log.push((self.cur as u16, n as u8, true));
        if write {
            self.vwrites |= 1 << n;
        }
    }
    fn vl(&self, n: u32) -> Option<u8> {
        let x = self.vlocal[n as usize];
        (x != 0xff).then_some(x)
    }
    /// Vn as an SSE source operand: xmm7 (from its V local), its cached
    /// xmm, or State. At most one per instruction.
    pub(super) fn vsrc(&mut self, n: u32) -> Rm {
        self.vnote(n, false);
        if let Some(x) = self.vl(n) {
            evex_rr(&mut self.a, false, 0x6f, 7, x);
            return Rm::Reg(7);
        }
        match self.vc_of(n) {
            Some(c) => Rm::Reg(c),
            None => Rm::Mem(vreg_raw(n)),
        }
    }
    pub(super) fn vload(&mut self, x: u8, n: u32) {
        self.vnote(n, false);
        if let Some(v) = self.vl(n) {
            evex_rr(&mut self.a, false, 0x6f, x, v);
        } else if let Some(c) = self.vc_of(n) {
            self.a.sse(P66, &[0x6f], x, Rm::Reg(c)); // MOVDQA
        } else {
            self.a.movdqu_load(x, vreg_raw(n));
            if !evex() {
                let c = self.vc_alloc(n);
                self.a.sse(P66, &[0x6f], c, Rm::Reg(x));
            }
        }
    }
    /// The low 64 bits of Vn, upper half zero.
    pub(super) fn vload_lo(&mut self, x: u8, n: u32) {
        self.vnote(n, false);
        if let Some(v) = self.vl(n) {
            evex_rr(&mut self.a, true, 0x7e, x, v);
            return;
        }
        match self.vc_of(n) {
            Some(c) => self.a.sse(PF3, &[0x7e], x, Rm::Reg(c)), // MOVQ
            None => self.a.movq_load(x, vreg_raw(n)),
        }
    }
    /// Store a whole vector result; Q = 0 zeroes the upper 64 bits.
    pub(super) fn vstore(&mut self, d: u32, x: u8, q: bool) {
        self.vnote(d, true);
        if let Some(v) = self.vl(d) {
            // the V local is the value now; State is written at exits
            evex_rr(&mut self.a, !q, if q { 0x6f } else { 0x7e }, v, x);
            self.vdirty |= 1 << d;
            self.vstored |= 1 << d;
            self.put_gen += 1;
            return;
        }
        if q {
            self.a.movdqu_store(vreg_raw(d), x);
        } else {
            self.a.movq_store(vreg_raw(d), x);
            self.a
                .mov_mi32(true, Mem::base(RBP, OFF_V + 16 * d as i32 + 8), 0);
        }
        if evex() {
            return;
        }
        let c = self.vc_alloc(d);
        if q {
            self.a.sse(P66, &[0x6f], c, Rm::Reg(x));
        } else {
            self.a.sse(PF3, &[0x7e], c, Rm::Reg(x));
        }
    }
    /// Load the low element (S or D) of Vn, zeroing the rest of the xmm.
    pub(super) fn sload(&mut self, x: u8, n: u32, double: bool) {
        if let Some(v) = self.vl(n) {
            self.vnote(n, false);
            evex_rr(&mut self.a, true, 0x7e, x, v); // VMOVQ: upper 64 zero
            if !double {
                self.a.sse_imm(P66, &[0x3a, 0x21], x, Rm::Reg(x), 0x0e); // INSERTPS: lanes 1-3 zero
            }
            return;
        }
        self.vnote(n, false);
        if double {
            self.a.movq_load(x, vreg_raw(n));
        } else {
            self.a.movd_load(x, vreg_raw(n));
        }
    }
    /// Store a 64-bit GPR value as the whole of Vd (upper 64 bits zero).
    fn store_low64(&mut self, d: u32, r: u8) {
        self.a.movq_xr(X0, r);
        self.vstore(d, X0, true);
    }
    /// Emit `body`; if it jumps to the returned slow label, run the exact helper.
    pub(super) fn with_slow(&mut self, body: impl FnOnce(&mut Self) -> Vec<usize>) {
        self.vno = true;
        let slow_jumps = body(self);
        let done = self.a.jmp32();
        let slow = self.a.len();
        for j in slow_jumps {
            self.a.patch32(j, slow);
        }
        self.helper();
        let end = self.a.len();
        self.a.patch32(done, end);
        self.flags_live = false;
    }
    /// JP to slow path if any of `lanes` (mask) in xmm `x` is NaN.
    pub(super) fn nan_check_scalar(&mut self, x: u8, double: bool) -> usize {
        if double {
            self.a.sse(P66, &[0x2e], x, Rm::Reg(x)); // UCOMISD x, x
        } else {
            self.a.sse(None, &[0x2e], x, Rm::Reg(x)); // UCOMISS x, x
        }
        self.a.jcc32(cc::P)
    }
    pub(super) fn nan_check_vector(&mut self, x: u8, double: bool, lanes_mask: i32) -> usize {
        // X2 = unordered(x, x); EAX = movemask; any bit -> slow.
        self.a.sse(None, &[0x28], X2, Rm::Reg(x)); // MOVAPS X2, x
        if double {
            self.a.sse_imm(P66, &[0xc2], X2, Rm::Reg(X2), 3);
            self.a.sse(P66, &[0x50], RAX, Rm::Reg(X2));
        } else {
            self.a.sse_imm(None, &[0xc2], X2, Rm::Reg(X2), 3);
            self.a.sse(None, &[0x50], RAX, Rm::Reg(X2));
        }
        self.a.test_ri(false, RAX, lanes_mask as u32);
        self.a.jcc32(cc::NE)
    }

    /// Jump to slow if 0 < |lane| <= min normal in any lane of xmm `x`: Arm
    /// detects underflow before rounding, x86 after, so only there can UFC differ.
    pub(super) fn tiny_check(&mut self, x: u8, double: bool, lanes: u32) -> usize {
        if lanes == 1 {
            if double {
                self.a.movq_rx(RAX, x);
                self.a.alu_rr(Alu::Add, true, RAX, RAX);
                let zero = self.a.jcc8(cc::E);
                self.a.mov_ri(RCX, 0x0010_0000_0000_0000u64 << 1);
                self.a.alu_rr(Alu::Cmp, true, RAX, RCX);
                let j = self.a.jcc32(cc::BE);
                let here = self.a.len();
                self.a.patch8(zero, here);
                return j;
            }
            self.a.movd_rx(RAX, x);
            self.a.alu_rr(Alu::Add, false, RAX, RAX);
            let zero = self.a.jcc8(cc::E);
            self.a.alu_ri(Alu::Cmp, false, RAX, 0x0080_0000 << 1);
            let j = self.a.jcc32(cc::BE);
            let here = self.a.len();
            self.a.patch8(zero, here);
            return j;
        }
        // Vector: X2 = lanes << 1 (sign dropped); tiny = (X2 > 0) & !(X2 > thr).
        const X3: u8 = 3;
        const X4: u8 = 4;
        self.a.sse(None, &[0x28], X2, Rm::Reg(x));
        if double {
            self.a.sse_imm(P66, &[0x73], 6, Rm::Reg(X2), 1); // PSLLQ X2, 1
            self.a.mov_ri(RAX, 0x0010_0000_0000_0000u64 << 1);
            self.a.movq_xr(X3, RAX);
            self.a.sse(P66, &[0x6c], X3, Rm::Reg(X3)); // PUNPCKLQDQ: broadcast
        } else {
            self.a.sse_imm(P66, &[0x72], 6, Rm::Reg(X2), 1); // PSLLD X2, 1
            self.a.mov_ri(RAX, 0x0080_0000u64 << 1);
            self.a.movd_xr(X3, RAX);
            self.a.sse_imm(P66, &[0x70], X3, Rm::Reg(X3), 0); // PSHUFD broadcast
        }
        let gt: &[u8] = if double { &[0x38, 0x37] } else { &[0x66] };
        self.a.sse(P66, &[0xef], X4, Rm::Reg(X4)); // X4 = 0
        self.a.sse(P66, &[0x6f], 5, Rm::Reg(X2)); // X5 = X2 (MOVDQA)
        self.a.sse(P66, gt, 5, Rm::Reg(X4)); // X5 = X2 > 0
        self.a.sse(P66, gt, X2, Rm::Reg(X3)); // X2 = X2 > thr
        self.a.sse(P66, &[0xdf], X2, Rm::Reg(5)); // X2 = ~X2 & X5
        if double {
            self.a.sse(P66, &[0x50], RAX, Rm::Reg(X2));
        } else {
            self.a.sse(None, &[0x50], RAX, Rm::Reg(X2));
        }
        self.a.test_ri(false, RAX, (1u32 << lanes) - 1);
        self.a.jcc32(cc::NE)
    }

    /// Returns false if `w` has no native translation (caller uses the helper).
    pub(super) fn simd_fp_native(&mut self, w: u32, live: bool) -> bool {
        if self.int_native(w) || self.fpv_native(w) {
            self.vaware = true;
            return true;
        }
        if w & 0x5f00_0000 == 0x1e00_0000 && w & (1 << 21) != 0 {
            return self.scalar_fp(w, live);
        }
        if w & 0x5f00_0000 == 0x1f00_0000 {
            return self.fma(w);
        }
        if w & 0x9fe0_8400 == 0x0e00_0400 {
            let r = self.copy(w);
            self.vc_drop(w & 31);
            self.vaware = r;
            return r;
        }
        if w & 0x9ff8_0400 == 0x0f00_0400 {
            let r = self.movi(w);
            self.vc_drop(w & 31);
            self.vaware = r;
            return r;
        }
        if w & 0x9f20_0400 == 0x0e20_0400 {
            let r = self.three_same(w);
            self.vaware = r;
            return r;
        }
        if w & 0xdfc0_fc00 == 0x5f40_0400 || w & 0xdfc0_fc00 == 0x5f40_5400 {
            // Scalar SSHR/USHR #imm and SHL #imm on D
            let d = w & 31;
            let n = (w >> 5) & 31;
            let immhb = (w >> 16) & 0x7f;
            let u = w & (1 << 29) != 0;
            let left = (w >> 12) & 0xf == 5;
            if left && u {
                return false; // SLI
            }
            self.a.mov_rm(true, RAX, vreg(n));
            if left {
                self.a.shift_ri(Shift::Shl, true, RAX, (immhb - 64) as u8);
            } else {
                let sh = 128 - immhb;
                if sh == 64 {
                    if u {
                        self.a.mov_ri(RAX, 0);
                    } else {
                        self.a.shift_ri(Shift::Sar, true, RAX, 63);
                    }
                } else {
                    self.a
                        .shift_ri(if u { Shift::Shr } else { Shift::Sar }, true, RAX, sh as u8);
                }
            }
            self.store_low64(d, RAX);
            return true;
        }
        false
    }

    fn copy(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let op = w & (1 << 29) != 0;
        let imm5 = (w >> 16) & 31;
        let imm4 = (w >> 11) & 15;
        let d = w & 31;
        let n = (w >> 5) & 31;
        let size = imm5.trailing_zeros();
        if size > 3 {
            return false;
        }
        let bytes = 1u32 << size;
        let idx = imm5 >> (size + 1);
        let load_lane =
            |t: &mut Self, dst: u8, m: Mem, signed: bool, wide: bool| match (size, signed) {
                (0, false) => t.a.movzx8_rm(dst, Rm::Mem(m)),
                (1, false) => t.a.movzx16_rm(dst, Rm::Mem(m)),
                (2, false) => t.a.mov_rm(false, dst, m),
                (0, true) => t.a.movsx8_rm(wide, dst, Rm::Mem(m)),
                (1, true) => t.a.movsx16_rm(wide, dst, Rm::Mem(m)),
                (2, true) => t.a.movsxd_rm(dst, Rm::Mem(m)),
                _ => t.a.mov_rm(true, dst, m),
            };
        let store_lane = |t: &mut Self, m: Mem, src: u8| match size {
            0 => t.a.mov8_mr(m, src),
            1 => t.a.mov16_mr(m, src),
            2 => t.a.mov_mr(false, m, src),
            _ => t.a.mov_mr(true, m, src),
        };
        if op {
            // INS (element)
            let src = imm4 >> size;
            load_lane(self, RAX, vlane(n, src * bytes), false, true);
            store_lane(self, vlane(d, idx * bytes), RAX);
            return true;
        }
        match imm4 {
            0 | 1 => {
                // DUP (element / general): replicate into RAX, store 1 or 2 qwords.
                if size == 3 && !q {
                    return false;
                }
                if imm4 == 0 {
                    load_lane(self, RAX, vlane(n, idx * bytes), false, true);
                } else {
                    self.get(RAX, n as u8, false, size == 3);
                    if size < 3 {
                        // truncate to the element
                        match size {
                            0 => self.a.movzx8_rm(RAX, Rm::Reg(RAX)),
                            1 => self.a.movzx16_rm(RAX, Rm::Reg(RAX)),
                            _ => self.a.mov_rr(false, RAX, RAX),
                        }
                    }
                }
                if size < 3 {
                    let k = [
                        0x0101_0101_0101_0101u64,
                        0x0001_0001_0001_0001,
                        0x0000_0001_0000_0001,
                    ][size as usize];
                    self.a.mov_ri(RCX, k);
                    self.a.imul_rr(true, RAX, RCX);
                }
                self.a.mov_mr(true, vreg(d), RAX);
                if q {
                    self.a.mov_mr(true, vlane(d, 8), RAX);
                } else {
                    self.a.mov_mi32(true, vlane(d, 8), 0);
                }
                true
            }
            3 if q => {
                // INS (general)
                self.get(RAX, n as u8, false, true);
                store_lane(self, vlane(d, idx * bytes), RAX);
                true
            }
            5 | 7 => {
                let signed = imm4 == 5;
                if signed && size > 2 - u32::from(!q) || !signed && (size == 3) != q {
                    return false;
                }
                load_lane(self, RAX, vlane(n, idx * bytes), signed, q);
                self.put(RAX, d as u8, false, q || !signed && size == 3);
                true
            }
            _ => false,
        }
    }

    fn movi(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let op = (w >> 29) & 1;
        let cmode = (w >> 12) & 15;
        let d = w & 31;
        if (w >> 11) & 1 != 0 || (cmode == 15 && op == 1 && !q) {
            return false;
        }
        let imm8 = u64::from(((w >> 16) & 7) << 5 | ((w >> 5) & 31));
        let Some(imm) = super::super::simd::expand_imm_pub(op, cmode, imm8) else {
            return false;
        };
        let orr_bic = cmode < 12 && cmode & 1 == 1;
        let mvni = op == 1 && cmode != 14 && cmode != 15 && !orr_bic;
        let value = if mvni { !imm } else { imm };
        // X1 = the 64-bit value in both halves
        let v = if orr_bic && op == 1 { !value } else { value };
        self.a.mov_ri(RAX, v);
        self.a.movq_xr(X1, RAX);
        self.a.sse(P66, &[0x6c], X1, Rm::Reg(X1)); // PUNPCKLQDQ
        if orr_bic {
            self.vload(X0, d);
            self.a
                .sse(P66, &[if op == 0 { 0xeb } else { 0xdb }], X0, Rm::Reg(X1));
            self.vstore(d, X0, q);
        } else {
            self.vstore(d, X1, q);
        }
        true
    }

    fn three_same(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let size = (w >> 22) & 3;
        let opc = (w >> 11) & 31;
        let d = w & 31;
        let n = (w >> 5) & 31;
        let m = (w >> 16) & 31;
        if opc == 3 {
            match (u, size) {
                (false, 2) if n == m => {
                    // MOV (vector)
                    self.vload(X0, n);
                }
                (false, 0) | (false, 2) | (true, 0) => {
                    self.vload(X0, n);
                    let opcode = match (u, size) {
                        (false, 0) => 0xdb,
                        (false, 2) => 0xeb,
                        _ => 0xef,
                    };
                    let src = self.vsrc(m);
                    self.a.sse(P66, &[opcode], X0, src);
                }
                (false, 1) => {
                    // BIC: n & ~m
                    self.vload(X0, m);
                    let src = self.vsrc(n);
                    self.a.sse(P66, &[0xdf], X0, src);
                }
                (false, _) => {
                    // ORN: n | ~m
                    self.vload(X0, m);
                    self.a.sse(P66, &[0x76], X1, Rm::Reg(X1)); // all ones
                    self.a.sse(P66, &[0xef], X0, Rm::Reg(X1));
                    let src = self.vsrc(n);
                    self.a.sse(P66, &[0xeb], X0, src);
                }
                (true, s) => {
                    // BSL: m ^ ((m ^ n) & d); BIT: d ^ ((d ^ n) & m); BIF: d ^ ((d ^ n) & ~m)
                    let (base, sel) = if s == 1 { (m, d) } else { (d, m) };
                    self.vload(X0, base);
                    self.vload(X1, n);
                    self.a.sse(P66, &[0xef], X1, Rm::Reg(X0)); // X1 = base ^ n
                    if s == 3 {
                        // X1 & ~m: PANDN computes ~dst & src
                        self.vload(X2, sel);
                        self.a.sse(P66, &[0xdf], X2, Rm::Reg(X1));
                        self.a.sse(P66, &[0xef], X0, Rm::Reg(X2));
                    } else {
                        let src = self.vsrc(sel);
                        self.a.sse(P66, &[0xdb], X1, src);
                        self.a.sse(P66, &[0xef], X0, Rm::Reg(X1));
                    }
                }
            }
            self.vstore(d, X0, q);
            return true;
        }
        if opc >= 0x18 {
            return self.vector_fp(w);
        }
        if size == 3 && !q {
            return false;
        }
        if matches!(opc, 1 | 5) && size < 2 {
            // SQADD/UQADD/SQSUB/UQSUB .8b/.16b/.4h/.8h with FPSR.QC
            let (sat, wrap): (u8, u8) = match (opc, u, size) {
                (1, false, 0) => (0xec, 0xfc),
                (1, false, _) => (0xed, 0xfd),
                (1, true, 0) => (0xdc, 0xfc),
                (1, true, _) => (0xdd, 0xfd),
                (5, false, 0) => (0xe8, 0xf8),
                (5, false, _) => (0xe9, 0xf9),
                (5, true, 0) => (0xd8, 0xf8),
                (_, _, _) => (0xd9, 0xf9),
            };
            if q {
                self.vload(X0, n);
                self.vload(X1, m);
            } else {
                self.vload_lo(X0, n);
                self.vload_lo(X1, m);
            }
            self.a.sse(P66, &[0x6f], X2, Rm::Reg(X0)); // X2 = n
            self.a.sse(P66, &[sat], X0, Rm::Reg(X1));
            self.a.sse(P66, &[wrap], X2, Rm::Reg(X1));
            self.a.sse(P66, &[0x74], X2, Rm::Reg(X0)); // PCMPEQB
            self.a.sse(P66, &[0xd7], RAX, Rm::Reg(X2)); // PMOVMSKB
            self.a.alu_ri(Alu::Cmp, false, RAX, 0xffff);
            let same = self.a.jcc8(cc::E);
            self.a.mov_ri(RAX, 1 << 27);
            self.a.alu_mr(Alu::Or, true, Mem::base(RBP, OFF_FPSR), RAX);
            let here = self.a.len();
            self.a.patch8(same, here);
            self.vstore(d, X0, q);
            return true;
        }
        let opcode: &[u8] = match (opc, u, size) {
            (16, false, 0) => &[0xfc],
            (16, false, 1) => &[0xfd],
            (16, false, 2) => &[0xfe],
            (16, false, 3) => &[0xd4],
            (16, true, 0) => &[0xf8],
            (16, true, 1) => &[0xf9],
            (16, true, 2) => &[0xfa],
            (16, true, 3) => &[0xfb],
            (17, true, 0) => &[0x74],
            (17, true, 1) => &[0x75],
            (17, true, 2) => &[0x76],
            (17, true, 3) => &[0x38, 0x29],
            (6, false, 0) => &[0x64],
            (6, false, 1) => &[0x65],
            (6, false, 2) => &[0x66],
            (6, false, 3) => &[0x38, 0x37],
            (19, false, 1) => &[0xd5],
            (19, false, 2) => &[0x38, 0x40],
            _ => return false,
        };
        self.vload(X0, n);
        let src = self.vsrc(m);
        self.a.sse(P66, opcode, X0, src);
        self.vstore(d, X0, q);
        true
    }

    fn vector_fp(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let size = (w >> 22) & 3;
        let opc = (w >> 11) & 31;
        let double = size & 1 == 1;
        let d = w & 31;
        let n = (w >> 5) & 31;
        let m = (w >> 16) & 31;
        if double && !q {
            return false;
        }
        let op = match (opc, u, size >> 1) {
            (0x1a, false, 0) => 0x58, // FADD
            (0x1a, false, 1) => 0x5c, // FSUB
            (0x1b, true, 0) => 0x59,  // FMUL
            (0x1f, true, 0) => 0x5e,  // FDIV
            _ => return false,
        };
        let prefix = if double { P66 } else { None };
        let lanes = if double {
            3
        } else if q {
            15
        } else {
            3
        };
        self.with_slow(|t| {
            if q {
                t.vload(X0, n);
                t.vload(X1, m);
            } else {
                t.vload_lo(X0, n);
                t.vload_lo(X1, m);
            }
            t.a.sse(prefix, &[op], X0, Rm::Reg(X1));
            let mut j = vec![t.nan_check_vector(X0, double, lanes)];
            if op == 0x59 || op == 0x5e {
                let n = if double {
                    2
                } else if q {
                    4
                } else {
                    2
                };
                j.push(t.tiny_check(X0, double, n));
            }
            t.vstore(d, X0, q);
            j
        });
        true
    }

    fn fma(&mut self, w: u32) -> bool {
        let ty = (w >> 22) & 3;
        if ty > 1 || !std::is_x86_feature_detected!("fma") {
            return false;
        }
        let double = ty == 1;
        let d = w & 31;
        let n = (w >> 5) & 31;
        let m = (w >> 16) & 31;
        let a = (w >> 10) & 31;
        let o1 = w & (1 << 21) != 0;
        let o0 = w & (1 << 15) != 0;
        // FMADD: a + n*m (231 FMADD); FMSUB: a - n*m (FNMADD); FNMADD: -a - n*m
        // (FNMSUB); FNMSUB: n*m - a (FMSUB).
        let opcode = match (o1, o0) {
            (false, false) => 0xb9,
            (false, true) => 0xbd,
            (true, false) => 0xbf,
            (true, true) => 0xbb,
        };
        self.with_slow(|t| {
            t.sload(X0, a, double);
            t.sload(X1, n, double);
            t.sload(X2, m, double);
            // VEX.LIG.66.0F38.W{1,0} opcode /r: X0 = X0 op X1 * X2
            t.a.bytes(&[
                0xc4,
                0xe2,
                (u8::from(double) << 7) | ((!X1 & 15) << 3) | 0x01,
                opcode,
            ]);
            t.a.byte(0xc0 | (X0 << 3) | X2);
            let j = t.nan_check_scalar(X0, double);
            let k = t.tiny_check(X0, double, 1);
            t.vstore(d, X0, true);
            vec![j, k]
        });
        true
    }

    fn scalar_fp(&mut self, w: u32, live: bool) -> bool {
        let ty = (w >> 22) & 3;
        let d = w & 31;
        let n = (w >> 5) & 31;
        let m = (w >> 16) & 31;
        let sf = w >> 31 != 0;
        let double = ty == 1;
        let pf = if double { PF2 } else { PF3 };
        match (w >> 10) & 3 {
            0 if (w >> 10) & 0x3f == 0 => {
                // conversions between FP and integer
                let rmode = (w >> 19) & 3;
                let opc = (w >> 16) & 7;
                match (opc, rmode, sf, ty) {
                    (6, 0, false, 0) | (6, 0, true, 1) => {
                        self.vload_lo(X0, n);
                        if sf {
                            self.a.movq_rx(RAX, X0);
                        } else {
                            self.a.movd_rx(RAX, X0);
                        }
                        self.put(RAX, d as u8, false, sf);
                    }
                    (7, 0, false, 0) | (7, 0, true, 1) => {
                        self.get(RAX, n as u8, false, sf);
                        self.store_low64(d, RAX);
                    }
                    (6, 1, true, 2) => {
                        self.vload(X0, n);
                        self.a.sse_w_imm(P66, &[0x3a, 0x16], X0, Rm::Reg(RAX), 1); // PEXTRQ
                        self.put(RAX, d as u8, false, true);
                    }
                    (7, 1, true, 2) => {
                        self.get(RAX, n as u8, false, true);
                        self.vload(X0, d);
                        self.a.sse_w_imm(P66, &[0x3a, 0x22], X0, Rm::Reg(RAX), 1); // PINSRQ
                        self.vstore(d, X0, true);
                    }
                    (2, 0, _, 0 | 1) => {
                        // SCVTF from W/X
                        self.get(RAX, n as u8, false, sf);
                        if !sf {
                            self.a.movsxd_rm(RAX, Rm::Reg(RAX));
                        }
                        self.a.sse(P66, &[0xef], X0, Rm::Reg(X0));
                        self.a.sse_w(pf, &[0x2a], X0, Rm::Reg(RAX));
                        self.vstore(d, X0, true);
                    }
                    (0, 3, _, 0 | 1) => {
                        // FCVTZS to W/X: CVTT*2SI, sentinel -> exact helper
                        self.with_slow(|t| {
                            t.sload(X0, n, double);
                            if sf {
                                t.a.sse_w(pf, &[0x2c], RAX, Rm::Reg(X0));
                                t.a.mov_ri(RCX, 1u64 << 63);
                                t.a.alu_rr(Alu::Cmp, true, RAX, RCX);
                            } else {
                                t.a.sse(pf, &[0x2c], RAX, Rm::Reg(X0));
                                t.a.alu_ri(Alu::Cmp, false, RAX, i32::MIN);
                            }
                            let j = t.a.jcc32(cc::E);
                            t.put(RAX, d as u8, false, sf);
                            vec![j]
                        });
                    }
                    _ => return false,
                }
                true
            }
            0 if (w >> 10) & 0x7 == 4 && ty <= 1 => {
                // FMOV (scalar, immediate)
                let imm8 = ((w >> 13) & 0xff) as u8;
                let v = crate::fp::soft::Format::of(double).expand_imm(imm8);
                self.a.mov_ri(RAX, v);
                self.store_low64(d, RAX);
                true
            }
            0 if (w >> 10) & 0x1f == 0x10 && ty <= 1 => {
                let opc = (w >> 15) & 63;
                match opc {
                    0..=2 => {
                        self.vload_lo(X0, n);
                        if double {
                            self.a.movq_rx(RAX, X0);
                        } else {
                            self.a.movd_rx(RAX, X0);
                        }
                        let bit = if double { 63 } else { 31 };
                        match opc {
                            1 => {
                                // BTR
                                self.a.bytes(&[0x48, 0x0f, 0xba, 0xf0, bit]);
                            }
                            2 => {
                                // BTC
                                self.a.bytes(&[0x48, 0x0f, 0xba, 0xf8, bit]);
                            }
                            _ => {}
                        }
                        self.store_low64(d, RAX);
                        true
                    }
                    3 => {
                        self.with_slow(|t| {
                            t.sload(X0, n, double);
                            t.a.sse(pf, &[0x51], X0, Rm::Reg(X0));
                            let j = t.nan_check_scalar(X0, double);
                            t.vstore(d, X0, true);
                            vec![j]
                        });
                        true
                    }
                    4 | 5 if (opc == 5) != double => {
                        // FCVT S<->D
                        self.with_slow(|t| {
                            t.sload(X1, n, double);
                            t.a.sse(P66, &[0xef], X0, Rm::Reg(X0));
                            t.a.sse(pf, &[0x5a], X0, Rm::Reg(X1));
                            let mut j = vec![t.nan_check_scalar(X0, !double)];
                            if double {
                                j.push(t.tiny_check(X0, false, 1));
                            }
                            t.vstore(d, X0, true);
                            j
                        });
                        true
                    }
                    9..=11 => {
                        // FRINTP / FRINTM / FRINTZ: ROUNDSD imm (+8: no inexact)
                        let mode = match opc {
                            9 => 2,
                            10 => 1,
                            _ => 3,
                        } | 8;
                        self.with_slow(|t| {
                            t.sload(X0, n, double);
                            t.a.sse_imm(
                                P66,
                                &[0x3a, if double { 0x0b } else { 0x0a }],
                                X0,
                                Rm::Reg(X0),
                                mode,
                            );
                            let j = t.nan_check_scalar(X0, double);
                            t.vstore(d, X0, true);
                            vec![j]
                        });
                        true
                    }
                    _ => false,
                }
            }
            0 if (w >> 10) & 0xf == 0x8 && ty <= 1 => {
                // FCMP / FCMPE -> NZCV image
                self.sload(X0, n, double);
                if w & 8 != 0 {
                    self.a.sse(P66, &[0xef], X1, Rm::Reg(X1));
                } else {
                    self.sload(X1, m, double);
                }
                let signal = w & 16 != 0;
                let op = if signal { 0x2f } else { 0x2e };
                self.a
                    .sse(if double { P66 } else { None }, &[op], X0, Rm::Reg(X1));
                let img = |nzcv: u64| super::super::flags_from_nzcv(nzcv << 28) as u16;
                let unord = self.a.jcc32(cc::P);
                let less = self.a.jcc32(cc::B);
                let eq = self.a.jcc32(cc::E);
                self.a.mov16_mi(Mem::base(RBP, OFF_FLAGS), img(0b0010));
                let mut ends = vec![self.a.jmp32()];
                for (j, nzcv) in [(unord, 0b0011), (less, 0b1000), (eq, 0b0110)] {
                    let here = self.a.len();
                    self.a.patch32(j, here);
                    self.a.mov16_mi(Mem::base(RBP, OFF_FLAGS), img(nzcv));
                    ends.push(self.a.jmp32());
                }
                let end = self.a.len();
                for j in ends {
                    self.a.patch32(j, end);
                }
                true
            }
            2 if ty <= 1 => {
                let op = match (w >> 12) & 15 {
                    0 => 0x59,
                    1 => 0x5e,
                    2 => 0x58,
                    3 => 0x5c,
                    _ => return false,
                };
                self.with_slow(|t| {
                    t.sload(X0, n, double);
                    t.sload(X1, m, double);
                    t.a.sse(pf, &[op], X0, Rm::Reg(X1));
                    let mut j = vec![t.nan_check_scalar(X0, double)];
                    if op == 0x59 || op == 0x5e {
                        j.push(t.tiny_check(X0, double, 1));
                    }
                    t.vstore(d, X0, true);
                    j
                });
                true
            }
            3 if ty <= 1 => {
                // FCSEL
                let Some(c) = x86_cond((w >> 12) & 15) else {
                    self.sload(X0, n, double);
                    self.vstore(d, X0, true);
                    return true;
                };
                self.need_flags(live);
                let take_n = self.a.jcc32(c);
                self.sload(X0, m, double);
                let done = self.a.jmp32();
                let here = self.a.len();
                self.a.patch32(take_n, here);
                self.sload(X0, n, double);
                let end = self.a.len();
                self.a.patch32(done, end);
                self.vstore(d, X0, true);
                self.flags_live = true;
                true
            }
            _ => false,
        }
    }
}
