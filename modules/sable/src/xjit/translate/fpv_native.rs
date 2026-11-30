//! Native x86 translations of the FP vector forms shading kernels run per
//! pixel: FMLA/FMLS (vector and by element, fused with FMA3), FMUL by
//! element, FCMEQ/FCMGE/FCMGT (register and against zero, FCMLE/FCMLT #0),
//! FRINTN/M/P/Z/X/I, and FCVTZS/FCVTZU (single precision).
//!
//! Same contract as fp_native.rs: results equal Arm for non-NaN values with
//! FZ = 0. A NaN result or a value at or below the minimum normal (tininess)
//! re-runs the instruction in the exact helper. Conversions check the range
//! before converting, so an out-of-range lane never raises x86 flags Arm
//! would not. Compares are exact: CMPPS predicates have Arm's NaN and
//! signalling behaviour (EQ quiet, GE/GT signalling).
use super::*;

const P66: Option<u8> = Some(0x66);
const PF2: Option<u8> = Some(0xf2);
const PF3: Option<u8> = Some(0xf3);
const X0: u8 = 0;
const X1: u8 = 1;
const X2: u8 = 2;
const X3: u8 = 3;
const X4: u8 = 4;

fn vlane(n: u32, byte: u32) -> Mem {
    assert!(
        !vreg_resident(),
        "xjit: direct State V lane access in a V-register-resident instruction"
    );
    Mem::base(RBP, OFF_V + 16 * n as i32 + byte as i32)
}

impl Tr<'_> {
    pub(super) fn fpv_native(&mut self, w: u32) -> bool {
        if w & 0x7f20_fc00 == 0x1e20_0000 && (w >> 22) & 3 <= 1 && self.fp_int(w) {
            return true;
        }
        if w & 0x7f3f_0000 == 0x1e18_0000 && (w >> 22) & 3 <= 1 {
            return self.fcvtzs_fixed(w);
        }
        if w & 0xff20_0c00 == 0x1e20_0800 && (w >> 22) & 3 <= 1 && matches!((w >> 12) & 15, 4..=7) {
            return self.fminmax_scalar(w);
        }
        if w & 0xffe0_fc00 == 0x5e00_0400 {
            return self.dup_scalar(w);
        }
        if w & 0xffbe_fc00 == 0x7e30_d800 {
            return self.faddp_scalar(w);
        }
        if w & 0x9f20_0400 == 0x0e20_0400 {
            let opc = (w >> 11) & 31;
            return match (opc, w & (1 << 29) != 0) {
                (0x19, false) => self.fmla_vec(w),
                (0x1c, _) => self.fcm_reg(w),
                _ => false,
            };
        }
        if w & 0x9f00_0400 == 0x0f00_0000 || w & 0xdf00_0400 == 0x5f00_0000 {
            return self.by_elem(w);
        }
        if w & 0x9f3e_0c00 == 0x0e20_0800 {
            return self.fp_two_misc(w);
        }
        false
    }

    /// Load Vn: the whole register, or (Q = 0) the low 64 bits with the rest
    /// zero, so unused lanes never raise flags.
    fn vin(&mut self, x: u8, n: u32, q: bool) {
        if q {
            self.vload(x, n);
        } else {
            self.vload_lo(x, n);
        }
    }
    fn bcast32(&mut self, x: u8, v: u32) {
        self.a.mov_ri(RAX, u64::from(v));
        self.a.movd_xr(x, RAX);
        self.a.sse_imm(P66, &[0x70], x, Rm::Reg(x), 0); // PSHUFD
    }
    /// VEX.128.66.0F38 FMA, X0 = X0 op X1 * X2 (231 form).
    fn fma231(&mut self, opcode: u8, double: bool) {
        self.a.bytes(&[
            0xc4,
            0xe2,
            (u8::from(double) << 7) | ((!X1 & 15) << 3) | 0x01,
            opcode,
        ]);
        self.a.byte(0xc0 | (X0 << 3) | X2);
    }
    fn lanes(double: bool, q: bool) -> (i32, u32) {
        match (double, q) {
            (true, _) => (3, 2),
            (false, true) => (15, 4),
            (false, false) => (3, 2),
        }
    }

    /// PSRLD (/2) or PSLLD (/6) by an immediate.
    fn pshift_d(&mut self, x: u8, ext: u8, sh: u8) {
        self.a.sse_imm(P66, &[0x72], ext, Rm::Reg(x), sh);
    }

    /// UCVTF, FCVTZU, and FCVTN/P/M (S and U) between W/X and S/D. Every
    /// float->int form checks the input's range on its bits first, so x86
    /// never raises a flag Arm would not (out of range goes to the helper).
    fn fp_int(&mut self, w: u32) -> bool {
        let sf = w >> 31 != 0;
        let double = (w >> 22) & 1 == 1;
        let rmode = (w >> 19) & 3;
        let opc = (w >> 16) & 7;
        let (d, n) = (w & 31, (w >> 5) & 31);
        let pf = if double { PF2 } else { PF3 };
        if opc == 3 && rmode == 0 {
            // UCVTF: a 32-bit source is exact as a signed 64-bit one; a 64-bit
            // source with the top bit set takes the helper
            self.with_slow(|t| {
                t.get(RAX, n as u8, false, sf);
                let mut j = vec![];
                if sf {
                    t.a.test_rr(true, RAX, RAX);
                    j.push(t.a.jcc32(cc::S));
                }
                t.a.sse(P66, &[0xef], X0, Rm::Reg(X0));
                t.a.sse_w(pf, &[0x2a], X0, Rm::Reg(RAX));
                t.vstore(d, X0, true);
                j
            });
            return true;
        }
        if opc > 1 || (opc == 0 && rmode == 3) {
            return false; // FCVTZS: fp_native; FCVTA*, FMOV, SCVTF elsewhere
        }
        let unsigned = opc == 1;
        // limits on the magnitude's high word: (single bits, double high 32)
        let (lim_s, lim_d) = match (unsigned, sf, rmode == 3) {
            (true, false, true) => (0x4f80_0000u32, 0x41f0_0000u32), // < 2^32
            (true, false, false) => (0x4f80_0000, 0x41e0_0000),      // < 2^31 (ties to 2^32)
            (_, true, true) | (false, true, false) => (0x5f00_0000, 0x43d0_0000), // < 2^62/2^63
            (true, true, false) => (0x5f00_0000, 0x43d0_0000),
            (false, false, _) => (0x4f00_0000, 0x41d0_0000), // < 2^31 / 2^30
        };
        let lim = if double { lim_d } else { lim_s };
        self.with_slow(|t| {
            // ECX = sign and high bits of the input
            if double {
                t.vload_lo(X1, n);
                t.a.movq_rx(RCX, X1);
                t.a.shift_ri(Shift::Shr, true, RCX, 32);
            } else {
                t.vload_lo(X1, n);
                t.a.movd_rx(RCX, X1);
            }
            let mut j = vec![];
            if unsigned {
                // negative: only (-1, -0] when truncating, else the helper
                t.a.test_rr(false, RCX, RCX);
                let pos = t.a.jcc8(cc::NS);
                t.a.alu_ri(Alu::And, false, RCX, 0x7fff_ffff);
                t.a.alu_ri(
                    Alu::Cmp,
                    false,
                    RCX,
                    if double { 0x3ff0_0000 } else { 0x3f80_0000 },
                );
                if rmode == 3 {
                    j.push(t.a.jcc32(cc::AE));
                    t.a.alu_rr(Alu::Xor, false, RCX, RCX); // passes the limit check
                } else {
                    j.push(t.a.jmp32());
                }
                let here = t.a.len();
                t.a.patch8(pos, here);
            } else {
                t.a.alu_ri(Alu::And, false, RCX, 0x7fff_ffff);
            }
            t.a.alu_ri(Alu::Cmp, false, RCX, lim as i32);
            j.push(t.a.jcc32(cc::AE));
            if rmode == 3 {
                t.a.sse_w(pf, &[0x2c], RAX, Rm::Reg(X1)); // CVTTSx2SI r64
            } else {
                // ROUNDSS/SD to the mode (raises inexact like Arm), then exact
                let mode = match rmode {
                    0 => 0,
                    1 => 2,
                    _ => 1,
                };
                t.a.sse_imm(
                    P66,
                    &[0x3a, if double { 0x0b } else { 0x0a }],
                    X0,
                    Rm::Reg(X1),
                    mode,
                );
                t.a.sse_w(pf, &[0x2c], RAX, Rm::Reg(X0));
            }
            t.put(RAX, d as u8, false, sf);
            j
        });
        true
    }

    /// FCVTZS (scalar, fixed-point) to W/X: x * 2^fbits is exact, so with
    /// |x| < 2^(31 or 63 - fbits) checked first it converts like FCVTZS.
    fn fcvtzs_fixed(&mut self, w: u32) -> bool {
        let sf = w >> 31 != 0;
        let double = (w >> 22) & 1 == 1;
        let scale = (w >> 10) & 63;
        let (d, n) = (w & 31, (w >> 5) & 31);
        if !sf && scale < 32 {
            return false;
        }
        let fbits = 64 - scale;
        let width = if sf { 63 } else { 31 };
        if fbits >= width {
            return false;
        }
        let e = width - fbits; // limit 2^e
        let (lim, pf) = if double {
            ((1023 + e) << 20, PF2)
        } else {
            ((127 + e) << 23, PF3)
        };
        self.with_slow(|t| {
            if double {
                t.vload_lo(X1, n);
                t.a.movq_rx(RCX, X1);
                t.a.shift_ri(Shift::Shr, true, RCX, 32);
            } else {
                t.vload_lo(X1, n);
                t.a.movd_rx(RCX, X1);
            }
            t.a.alu_ri(Alu::And, false, RCX, 0x7fff_ffff);
            t.a.alu_ri(Alu::Cmp, false, RCX, lim as i32);
            let j = t.a.jcc32(cc::AE);
            t.sload(X0, n, double);
            if double {
                t.a.mov_ri(RAX, u64::from(1023 + fbits) << 52);
                t.a.movq_xr(X1, RAX);
            } else {
                t.a.mov_ri(RAX, u64::from(127 + fbits) << 23);
                t.a.movd_xr(X1, RAX);
            }
            t.a.sse(pf, &[0x59], X0, Rm::Reg(X1)); // exact
            t.a.sse_w(pf, &[0x2c], RAX, Rm::Reg(X0));
            t.put(RAX, d as u8, false, sf);
            vec![j]
        });
        true
    }

    /// FMAX/FMIN/FMAXNM/FMINNM (scalar): any NaN takes the helper; MINSS in
    /// both orders combined (OR for min, AND for max) gives Arm's signed zeros.
    fn fminmax_scalar(&mut self, w: u32) -> bool {
        let double = (w >> 22) & 1 == 1;
        let max = (w >> 12) & 1 == 0;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        let pf = if double { PF2 } else { PF3 };
        let op = if max { 0x5f } else { 0x5d };
        self.with_slow(|t| {
            t.sload(X0, n, double);
            t.sload(X1, m, double);
            t.a.sse(if double { P66 } else { None }, &[0x2e], X0, Rm::Reg(X1)); // UCOMIS
            let j = t.a.jcc32(cc::P);
            t.a.sse(P66, &[0x6f], X2, Rm::Reg(X0));
            t.a.sse(pf, &[op], X2, Rm::Reg(X1));
            t.a.sse(pf, &[op], X1, Rm::Reg(X0));
            t.a.sse(P66, &[if max { 0xdb } else { 0xeb }], X2, Rm::Reg(X1));
            t.vstore(d, X2, true);
            vec![j]
        });
        true
    }

    /// DUP (scalar, element) / MOV Vd, Vn.T[i].
    fn dup_scalar(&mut self, w: u32) -> bool {
        let imm5 = (w >> 16) & 31;
        let size = imm5.trailing_zeros();
        if size > 3 {
            return false;
        }
        let (d, n) = (w & 31, (w >> 5) & 31);
        let idx = imm5 >> (size + 1);
        self.load_sized(RAX, vlane(n, idx << size), size);
        self.a.mov_mr(true, vreg(d), RAX);
        self.a.mov_mi32(true, vlane(d, 8), 0);
        self.vc_drop(d);
        true
    }

    /// FADDP (scalar): Vn[0] + Vn[1].
    fn faddp_scalar(&mut self, w: u32) -> bool {
        let double = (w >> 22) & 1 == 1;
        let (d, n) = (w & 31, (w >> 5) & 31);
        let pf = if double { PF2 } else { PF3 };
        self.with_slow(|t| {
            if double {
                t.a.movq_load(X0, vreg(n));
                t.a.movq_load(X1, vlane(n, 8));
            } else {
                t.a.movd_load(X0, vreg(n));
                t.a.movd_load(X1, vlane(n, 4));
            }
            t.a.sse(pf, &[0x58], X0, Rm::Reg(X1));
            let j = t.nan_check_scalar(X0, double);
            t.vstore(d, X0, true);
            vec![j]
        });
        true
    }

    fn fmla_vec(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let sub = w & (1 << 23) != 0;
        let double = w & (1 << 22) != 0;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        if (double && !q) || !std::is_x86_feature_detected!("fma") {
            return false;
        }
        let (mask, count) = Self::lanes(double, q);
        self.with_slow(|t| {
            t.vin(X0, d, q);
            t.vin(X1, n, q);
            t.vin(X2, m, q);
            t.fma231(if sub { 0xbc } else { 0xb8 }, double);
            let j = vec![
                t.nan_check_vector(X0, double, mask),
                t.tiny_check(X0, double, count),
            ];
            t.vstore(d, X0, q);
            j
        });
        true
    }

    fn fcm_reg(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let a = w & (1 << 23) != 0;
        let double = w & (1 << 22) != 0;
        let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        if double && !q {
            return false;
        }
        // (first operand, second, predicate): EQ_OQ 0, LT_OS 1, LE_OS 2
        let (x, y, pred) = match (u, a) {
            (false, false) => (n, m, 0), // FCMEQ
            (true, false) => (m, n, 2),  // FCMGE: m <= n
            (true, true) => (m, n, 1),   // FCMGT: m < n
            _ => return false,
        };
        self.vin(X0, x, q);
        self.vin(X1, y, q);
        self.a.sse_imm(
            if double { P66 } else { None },
            &[0xc2],
            X0,
            Rm::Reg(X1),
            pred,
        );
        self.vstore(d, X0, q);
        true
    }

    fn by_elem(&mut self, w: u32) -> bool {
        let scalar = w & (1 << 28) != 0;
        let q = w & (1 << 30) != 0;
        let size = (w >> 22) & 3;
        let opcode = (w >> 12) & 15;
        if w & (1 << 29) != 0 || size < 2 || !matches!(opcode, 1 | 5 | 9) {
            return false;
        }
        let double = size == 3;
        let (h, l) = ((w >> 11) & 1, (w >> 21) & 1);
        let m = (w >> 16) & 31;
        let (d, n) = (w & 31, (w >> 5) & 31);
        if double && (l != 0 || (!q && !scalar)) {
            return false;
        }
        if opcode != 9 && !std::is_x86_feature_detected!("fma") {
            return false;
        }
        let (mask, count) = if scalar {
            (1, 1)
        } else {
            Self::lanes(double, q)
        };
        self.with_slow(|t| {
            t.vload(X2, m);
            if double {
                // PUNPCKLQDQ / PUNPCKHQDQ: element h in both halves
                t.a.sse(P66, &[if h == 0 { 0x6c } else { 0x6d }], X2, Rm::Reg(X2));
            } else {
                t.a.sse_imm(P66, &[0x70], X2, Rm::Reg(X2), ((h << 1 | l) * 0x55) as u8); // PSHUFD
            }
            if !scalar && !q {
                // unused upper lanes must not compute (0 x inf would raise IOC)
                t.a.sse(PF3, &[0x7e], X2, Rm::Reg(X2)); // MOVQ: zero the upper half
            }
            let load = |t: &mut Self, x: u8, r: u32| {
                if scalar {
                    t.sload(x, r, double);
                } else {
                    t.vin(x, r, q);
                }
            };
            if opcode == 9 {
                load(t, X0, n);
                let pf = match (scalar, double) {
                    (true, true) => PF2,
                    (true, false) => PF3,
                    (false, true) => P66,
                    (false, false) => None,
                };
                t.a.sse(pf, &[0x59], X0, Rm::Reg(X2));
            } else {
                load(t, X0, d);
                load(t, X1, n);
                let op = match (opcode == 5, scalar) {
                    (false, false) => 0xb8,
                    (true, false) => 0xbc,
                    (false, true) => 0xb9,
                    (true, true) => 0xbd,
                };
                t.fma231(op, double);
            }
            let j = if scalar {
                vec![t.nan_check_scalar(X0, double), t.tiny_check(X0, double, 1)]
            } else {
                vec![
                    t.nan_check_vector(X0, double, mask),
                    t.tiny_check(X0, double, count),
                ]
            };
            if scalar {
                t.vstore(d, X0, true);
            } else {
                t.vstore(d, X0, q);
            }
            j
        });
        true
    }

    fn fp_two_misc(&mut self, w: u32) -> bool {
        let q = w & (1 << 30) != 0;
        let u = w & (1 << 29) != 0;
        let a = w & (1 << 23) != 0;
        let double = w & (1 << 22) != 0;
        let opcode = (w >> 12) & 31;
        let (d, n) = (w & 31, (w >> 5) & 31);
        if double && !q {
            return false;
        }
        let pf = if double { P66 } else { None };
        match (opcode, u, a) {
            (0x0c..=0x0e, _, true) => {
                // FCMGT/FCMGE/FCMEQ/FCMLE/FCMLT #0
                self.vin(X0, n, q);
                self.a.sse(P66, &[0xef], X1, Rm::Reg(X1));
                let (zero_first, pred) = match (opcode, u) {
                    (0x0c, false) => (true, 1), // 0 < x
                    (0x0c, true) => (true, 2),  // 0 <= x
                    (0x0d, false) => (false, 0),
                    (0x0d, true) => (false, 2),  // x <= 0
                    (0x0e, false) => (false, 1), // x < 0
                    _ => return false,
                };
                let (dst, src) = if zero_first { (X1, X0) } else { (X0, X1) };
                self.a.sse_imm(pf, &[0xc2], dst, Rm::Reg(src), pred);
                self.vstore(d, dst, q);
                true
            }
            (0x18 | 0x19, _, _) => {
                // FRINTN/M/P/Z (exact modes, no inexact), X (FPCR mode,
                // inexact), I (FPCR mode, no inexact); FRINTA has no x86 mode
                let imm = match (opcode, u, a) {
                    (0x18, false, false) => 8,
                    (0x19, false, false) => 9,
                    (0x18, false, true) => 10,
                    (0x19, false, true) => 11,
                    (0x19, true, false) => 4,
                    (0x19, true, true) => 12,
                    _ => return false,
                };
                let (mask, _) = Self::lanes(double, q);
                self.with_slow(|t| {
                    t.vin(X0, n, q);
                    t.a.sse_imm(
                        P66,
                        &[0x3a, if double { 0x09 } else { 0x08 }],
                        X0,
                        Rm::Reg(X0),
                        imm,
                    );
                    let j = vec![t.nan_check_vector(X0, double, mask)];
                    t.vstore(d, X0, q);
                    j
                });
                true
            }
            (0x0f, _, true) => {
                // FABS (U=0) / FNEG (U=1): sign bit only, NaNs unchanged
                let bit = if double {
                    1u64 << 63
                } else {
                    0x8000_0000_8000_0000
                };
                self.vin(X0, n, q);
                self.a.mov_ri(RAX, if u { bit } else { !bit });
                self.a.movq_xr(X1, RAX);
                self.a.sse(P66, &[0x6c], X1, Rm::Reg(X1)); // PUNPCKLQDQ
                self.a
                    .sse(P66, &[if u { 0xef } else { 0xdb }], X0, Rm::Reg(X1));
                self.vstore(d, X0, q);
                true
            }
            (0x1d, _, false) if !double => {
                // SCVTF / UCVTF .2s/.4s: exact operands, one rounding (FPCR mode)
                self.vin(X0, n, q);
                if u {
                    self.a.sse(P66, &[0x6f], X1, Rm::Reg(X0));
                    self.pshift_d(X1, 2, 16); // hi 16 bits
                    self.pshift_d(X0, 6, 16);
                    self.pshift_d(X0, 2, 16); // lo 16 bits
                    self.a.sse(None, &[0x5b], X0, Rm::Reg(X0));
                    self.a.sse(None, &[0x5b], X1, Rm::Reg(X1));
                    self.bcast32(X2, 0x4780_0000); // 65536.0
                    self.a.sse(None, &[0x59], X1, Rm::Reg(X2)); // exact
                    self.a.sse(None, &[0x58], X0, Rm::Reg(X1));
                } else {
                    self.a.sse(None, &[0x5b], X0, Rm::Reg(X0)); // CVTDQ2PS
                }
                self.vstore(d, X0, q);
                true
            }
            (0x1b, _, true) if !double => {
                // FCVTZS / FCVTZU .2s/.4s: convert only when every lane is in
                // range (|x| < 2^31; FCVTZU also x >= 0 or |x| < 1)
                self.with_slow(|t| {
                    t.vin(X0, n, q);
                    t.a.sse(P66, &[0x6f], X1, Rm::Reg(X0));
                    t.bcast32(X2, 0x7fff_ffff);
                    t.a.sse(P66, &[0xdb], X1, Rm::Reg(X2)); // X1 = |x| bits
                    t.bcast32(X2, 0x4f00_0000);
                    t.a.sse(P66, &[0x66], X2, Rm::Reg(X1)); // X2 = |x| < 2^31
                    if u {
                        t.a.sse(P66, &[0x6f], X3, Rm::Reg(X0));
                        t.a.sse(P66, &[0x76], X3, Rm::Reg(X1)); // x >= 0
                        t.bcast32(X4, 0x3f80_0000);
                        t.a.sse(P66, &[0x66], X4, Rm::Reg(X1)); // |x| < 1
                        t.a.sse(P66, &[0xeb], X3, Rm::Reg(X4));
                        t.a.sse(P66, &[0xdb], X2, Rm::Reg(X3));
                    }
                    t.a.sse(P66, &[0xd7], RAX, Rm::Reg(X2)); // PMOVMSKB
                    t.a.alu_ri(Alu::Cmp, false, RAX, 0xffff);
                    let j = t.a.jcc32(cc::NE);
                    t.a.sse(PF3, &[0x5b], X0, Rm::Reg(X0)); // CVTTPS2DQ
                    t.vstore(d, X0, q);
                    vec![j]
                });
                true
            }
            _ => false,
        }
    }
}
