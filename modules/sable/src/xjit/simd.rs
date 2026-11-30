//! FP and AdvSIMD semantics for the helper interpreter (Arm ARM pseudocode).
//! FP arithmetic is bit-exact via `crate::fp::soft` (FPCR rounding is taken
//! as round-to-nearest; FZ/DN are not modelled). Saturation sets FPSR.QC.
use super::{
    State,
    interp::{R, Undefined, load, load128, setx, sext, store, store128, xr, xsp},
};
use crate::fp::soft::{self, F16, F32, F64, Format, Rounding};

const QC: u64 = 1 << 27;

pub(crate) fn set_v(st: &mut State, r: u32, v: u128) -> R<()> {
    st.v[r as usize] = v;
    Ok(())
}

#[inline]
fn mask(esize: u32) -> u64 {
    if esize >= 64 {
        u64::MAX
    } else {
        (1u64 << esize) - 1
    }
}
#[inline]
fn lane(v: u128, esize: u32, i: u32) -> u64 {
    ((v >> (i * esize)) as u64) & mask(esize)
}
#[inline]
fn put(v: &mut u128, esize: u32, i: u32, x: u64) {
    let m = (mask(esize) as u128) << (i * esize);
    *v = (*v & !m) | ((u128::from(x & mask(esize))) << (i * esize));
}
fn sx(x: u64, esize: u32) -> i64 {
    sext(x, esize) as i64
}
fn sat_s(v: i128, esize: u32, qc: &mut bool) -> u64 {
    let max = (1i128 << (esize - 1)) - 1;
    let min = -(1i128 << (esize - 1));
    if v > max {
        *qc = true;
        max as u64
    } else if v < min {
        *qc = true;
        min as u64 & mask(esize)
    } else {
        v as u64 & mask(esize)
    }
}
fn sat_u(v: i128, esize: u32, qc: &mut bool) -> u64 {
    let max = (1i128 << esize) - 1;
    if v > max {
        *qc = true;
        max as u64
    } else if v < 0 {
        *qc = true;
        0
    } else {
        v as u64
    }
}
fn fmt(esize: u32) -> Format {
    match esize {
        16 => F16,
        32 => F32,
        _ => F64,
    }
}
fn is_nan(f: Format, a: u64) -> bool {
    let e = soft_exp_mask(f);
    a & e == e && a & frac_mask(f) != 0
}
fn soft_exp_mask(f: Format) -> u64 {
    f.mask() & !f.sign_bit() & !frac_mask(f)
}
fn frac_mask(f: Format) -> u64 {
    if f == F16 {
        0x3ff
    } else if f == F32 {
        0x7f_ffff
    } else {
        0xf_ffff_ffff_ffff
    }
}
fn is_zero(f: Format, a: u64) -> bool {
    a & !f.sign_bit() & f.mask() == 0
}
fn is_inf(f: Format, a: u64) -> bool {
    a & !f.sign_bit() & f.mask() == soft_exp_mask(f)
}

/// FMAX/FMIN: NaNs propagate (via the shared NaN rules of FADD), +0 > -0.
fn fmax(f: Format, a: u64, b: u64, max: bool, fl: &mut u32) -> u64 {
    if is_nan(f, a) || is_nan(f, b) {
        return soft::add(f, a, b, false, fl);
    }
    let sign = f.sign_bit();
    if is_zero(f, a) && is_zero(f, b) {
        let _ = sign;
        return if max { a & b } else { a | b } & f.mask();
    }
    // Compare as sign-magnitude.
    let key = |x: u64| -> i128 {
        let m = i128::from(x & !sign & f.mask());
        if x & sign != 0 { -m } else { m }
    };
    let pick_a = if max {
        key(a) > key(b)
    } else {
        key(a) < key(b)
    };
    if pick_a { a } else { b }
}

/// FCMEQ/FCMGE/FCMGT (and absolute) as all-ones/zero.
fn fcompare(f: Format, a: u64, b: u64, op: u32, fl: &mut u32) -> bool {
    // op: 0 EQ, 1 GE, 2 GT
    let quiet = op == 0;
    let r = soft::fcmp(f, a, b, !quiet, fl) >> 28;
    // r = NZCV: 0b0110 eq, 0b1000 lt, 0b0010 gt, 0b0011 unordered
    match op {
        0 => r == 0b0110,
        1 => r == 0b0110 || r == 0b0010,
        _ => r == 0b0010,
    }
}

fn rmode_round(mode: u32) -> Rounding {
    match mode {
        0 => Rounding::Nearest,
        1 => Rounding::Ceil,
        2 => Rounding::Floor,
        3 => Rounding::Trunc,
        _ => Rounding::Away,
    }
}

fn frint(f: Format, a: u64, mode: Rounding, exact: bool, fl: &mut u32) -> u64 {
    let mut local = 0;
    let r = soft::round_int(f, a, mode, &mut local);
    *fl |= local;
    if exact && !is_nan(f, a) && r != a & f.mask() {
        *fl |= soft::IXC;
    }
    r
}

/// FRECPS: 2 - a*b (fused), FRSQRTS: (3 - a*b)/2, with the inf*0 special case.
fn frecps(f: Format, a: u64, b: u64, rsqrt: bool, fl: &mut u32) -> u64 {
    let na = soft::neg(f, a);
    if (is_inf(f, a) && is_zero(f, b)) || (is_zero(f, a) && is_inf(f, b)) {
        if is_nan(f, a) || is_nan(f, b) {
            return soft::mul_add(f, 0, na, b, fl);
        }
        let one = f.expand_imm(0x70);
        return if rsqrt {
            f.expand_imm(0x78)
        } else {
            soft::add(f, one, one, false, fl)
        };
    }
    let two = f.expand_imm(0x00);
    if rsqrt {
        let three = f.expand_imm(0x08);
        let r = soft::mul_add(f, three, na, b, fl);
        if is_nan(f, r) {
            return r;
        }
        // halve exactly (power-of-two scaling)
        soft::mul(f, r, f.expand_imm(0x60), fl)
    } else {
        soft::mul_add(f, two, na, b, fl)
    }
}

fn finish(st: &mut State, d: u32, v: u128, q: bool) {
    st.v[d as usize] = if q { v } else { v & u128::from(u64::MAX) };
}

/// One FP/AdvSIMD data-processing instruction.
pub(crate) fn exec(st: &mut State, w: u32) -> R<()> {
    let mut fl = 0u32;
    let mut qc = false;
    let r = exec_inner(st, w, &mut fl, &mut qc);
    st.fpsr |= u64::from(fl & 0x9f);
    if qc {
        st.fpsr |= QC;
    }
    r
}

fn exec_inner(st: &mut State, w: u32, fl: &mut u32, qc: &mut bool) -> R<()> {
    if w & 0x5f00_0000 == 0x1e00_0000 || w & 0x5f00_0000 == 0x1f00_0000 {
        return scalar_fp(st, w, fl);
    }
    if w & 0x9f00_0000 == 0x0e00_0000 || w & 0x9f00_0000 == 0x0f00_0000 {
        return vector(st, w, fl, qc);
    }
    if w & 0xdf00_0000 == 0x5e00_0000 || w & 0xdf00_0000 == 0x5f00_0000 {
        return scalar_simd(st, w, fl, qc);
    }
    if w & 0xff80_8000 == 0xce00_0000
        || w & 0xffe0_0000 == 0xce60_0000
        || w & 0xffe0_0000 == 0xce80_0000
        || w & 0xffff_f000 == 0xcec0_8000
    {
        return sha3(st, w);
    }
    Err(Undefined)
}

// ------------------------------------------------------------------
// Scalar floating point
// ------------------------------------------------------------------
fn ftype(w: u32) -> R<(Format, u32)> {
    match (w >> 22) & 3 {
        0 => Ok((F32, 32)),
        1 => Ok((F64, 64)),
        3 => Ok((F16, 16)),
        _ => Err(Undefined),
    }
}
fn vs(st: &State, n: u32, esize: u32) -> u64 {
    lane(st.v[n as usize], esize, 0)
}
fn set_s(st: &mut State, d: u32, esize: u32, x: u64) {
    st.v[d as usize] = u128::from(x & mask(esize));
}

fn scalar_fp(st: &mut State, w: u32, fl: &mut u32) -> R<()> {
    let d = w & 31;
    let n = (w >> 5) & 31;
    let m = (w >> 16) & 31;
    if w & 0x5f00_0000 == 0x1f00_0000 {
        // FMADD/FMSUB/FNMADD/FNMSUB
        let (f, es) = ftype(w)?;
        let a = (w >> 10) & 31;
        let o1 = w & (1 << 21) != 0;
        let o0 = w & (1 << 15) != 0;
        let mut x = vs(st, n, es);
        let y = vs(st, m, es);
        let mut acc = vs(st, a, es);
        if o0 != o1 {
            x = soft::neg(f, x);
        }
        if o1 {
            acc = soft::neg(f, acc);
        }
        let r = soft::mul_add(f, acc, x, y, fl);
        set_s(st, d, es, r);
        return Ok(());
    }
    if w & (1 << 21) == 0 {
        // fixed-point conversions
        return fixed_conv(st, w, fl);
    }
    let sf = w >> 31 != 0;
    match (w >> 10) & 3 {
        0 => {
            if (w >> 12) & 1 == 1 && (w >> 10) & 0x7 == 4 {
                // FMOV immediate: bits 12:10 = 100
                let (f, es) = ftype(w)?;
                set_s(st, d, es, f.expand_imm(((w >> 13) & 0xff) as u8));
                return Ok(());
            }
            if (w >> 10) & 0x1f == 0x10 {
                return fp_1src(st, w, fl);
            }
            if (w >> 10) & 0xf == 0x8 {
                // FCMP/FCMPE
                let (f, es) = ftype(w)?;
                let a = vs(st, n, es);
                let b = if w & 8 != 0 { 0 } else { vs(st, m, es) };
                let r = soft::fcmp(f, a, b, w & 16 != 0, fl);
                st.set_nzcv(r);
                return Ok(());
            }
            if (w >> 10) & 0x3f == 0 {
                return int_conv(st, w, sf, fl);
            }
            Err(Undefined)
        }
        1 => {
            // FCCMP/FCCMPE
            let (f, es) = ftype(w)?;
            if super::interp::condition(st.nzcv(), (w >> 12) & 15) {
                let r = soft::fcmp(f, vs(st, n, es), vs(st, m, es), w & 16 != 0, fl);
                st.set_nzcv(r);
            } else {
                st.set_nzcv(u64::from(w & 15) << 28);
            }
            Ok(())
        }
        2 => {
            let (f, es) = ftype(w)?;
            let a = vs(st, n, es);
            let b = vs(st, m, es);
            let r = match (w >> 12) & 15 {
                0 => soft::mul(f, a, b, fl),
                1 => soft::div(f, a, b, fl),
                2 => soft::add(f, a, b, false, fl),
                3 => soft::add(f, a, b, true, fl),
                4 => fmax(f, a, b, true, fl),
                5 => fmax(f, a, b, false, fl),
                6 => soft::min_max_num(f, a, b, true, fl),
                7 => soft::min_max_num(f, a, b, false, fl),
                8 => soft::neg(f, soft::mul(f, a, b, fl)),
                _ => return Err(Undefined),
            };
            set_s(st, d, es, r);
            Ok(())
        }
        _ => {
            // FCSEL
            let (_, es) = ftype(w)?;
            let pick = if super::interp::condition(st.nzcv(), (w >> 12) & 15) {
                n
            } else {
                m
            };
            let v = vs(st, pick, es);
            set_s(st, d, es, v);
            Ok(())
        }
    }
}

fn fp_1src(st: &mut State, w: u32, fl: &mut u32) -> R<()> {
    let d = w & 31;
    let n = (w >> 5) & 31;
    let (f, es) = ftype(w)?;
    let a = vs(st, n, es);
    let opc = (w >> 15) & 63;
    let r = match opc {
        0 => a,
        1 => soft::abs(f, a),
        2 => soft::neg(f, a),
        3 => soft::sqrt(f, a, fl),
        4 | 5 | 7 => {
            let (to, tes) = match opc {
                4 => (F32, 32),
                5 => (F64, 64),
                _ => (F16, 16),
            };
            if to == f {
                return Err(Undefined);
            }
            let r = soft::convert(f, to, a, fl);
            set_s(st, d, tes, r);
            return Ok(());
        }
        8 => frint(f, a, Rounding::Nearest, false, fl),
        9 => frint(f, a, Rounding::Ceil, false, fl),
        10 => frint(f, a, Rounding::Floor, false, fl),
        11 => frint(f, a, Rounding::Trunc, false, fl),
        12 => frint(f, a, Rounding::Away, false, fl),
        14 => frint(f, a, rmode_round(fpcr_rmode(st)), true, fl),
        15 => frint(f, a, rmode_round(fpcr_rmode(st)), false, fl),
        16..=19 if es != 16 => {
            let bits = if opc >= 18 { 64 } else { 32 };
            let mode = if opc & 1 == 0 {
                Rounding::Trunc
            } else {
                rmode_round(fpcr_rmode(st))
            };
            frint_n(f, a, mode, bits, fl)
        }
        _ => return Err(Undefined),
    };
    set_s(st, d, es, r);
    Ok(())
}

fn fpcr_rmode(st: &State) -> u32 {
    ((st.fpcr >> 22) & 3) as u32
}

fn int_conv(st: &mut State, w: u32, sf: bool, fl: &mut u32) -> R<()> {
    let d = w & 31;
    let n = (w >> 5) & 31;
    let rmode = (w >> 19) & 3;
    let opc = (w >> 16) & 7;
    let ty = (w >> 22) & 3;
    let bits = if sf { 64 } else { 32 };
    match (opc, rmode) {
        (6 | 7, _) => {
            // FMOV general <-> FP
            let to_gp = opc == 6;
            match (sf, ty, rmode) {
                (false, 0, 0) | (true, 1, 0) | (_, 3, 0) => {
                    let es = match ty {
                        0 => 32,
                        1 => 64,
                        _ => 16,
                    };
                    if to_gp {
                        let v = vs(st, n, es);
                        setx(st, d, v, sf);
                    } else {
                        let v = xr(st, n);
                        set_s(st, d, es, v);
                    }
                }
                (true, 2, 1) => {
                    if to_gp {
                        let v = lane(st.v[n as usize], 64, 1);
                        setx(st, d, v, true);
                    } else {
                        let mut v = st.v[d as usize];
                        put(&mut v, 64, 1, xr(st, n));
                        st.v[d as usize] = v;
                    }
                }
                (false, 1, 3) if to_gp => {
                    // FJCVTZS
                    let a = vs(st, n, 64);
                    let mut f2 = 0;
                    let r = js_convert(a, &mut f2);
                    *fl |= f2;
                    let exact = f2 == 0;
                    setx(st, d, r, false);
                    st.set_nzcv(if exact { 1 << 30 } else { 0 });
                }
                _ => return Err(Undefined),
            }
            Ok(())
        }
        (2 | 3, 0) => {
            let (f, es) = ftype(w)?;
            let r = soft::from_int(f, xr(st, n), opc == 2, bits, fl);
            set_s(st, d, es, r);
            Ok(())
        }
        (0 | 1, _) | (4 | 5, 0) => {
            let (f, es) = ftype(w)?;
            let mode = if opc >= 4 {
                Rounding::Away
            } else {
                rmode_round(rmode)
            };
            let r = soft::to_int(f, vs(st, n, es), opc & 1 == 0, bits, mode, fl);
            setx(st, d, r, sf);
            Ok(())
        }
        _ => Err(Undefined),
    }
}

/// FJCVTZS: double -> int32 with JavaScript modulo semantics.
fn js_convert(a: u64, fl: &mut u32) -> u64 {
    let exp = ((a >> 52) & 0x7ff) as i32;
    let sign = a >> 63 != 0;
    if exp == 0x7ff {
        *fl |= soft::IOC;
        return 0;
    }
    if exp == 0 {
        if a & !(1 << 63) != 0 {
            *fl |= soft::IXC;
        }
        return 0;
    }
    let sig = (a & ((1 << 52) - 1)) | (1 << 52);
    let e = exp - 1075;
    let int: u64 = if e >= 0 {
        if e >= 64 { 0 } else { sig << e }
    } else if -e >= 64 {
        0
    } else {
        sig >> -e
    };
    let frac = e < 0 && (-e >= 64 || sig & ((1u64 << -e) - 1) != 0);
    let r = if sign { int.wrapping_neg() } else { int } as u32;
    let fits =
        (r as i32 as i64) == if sign { -(int as i128) } else { int as i128 } as i64 && e < 32;
    if !fits {
        *fl |= soft::IOC;
    } else if frac {
        *fl |= soft::IXC;
    }
    u64::from(r)
}

fn fixed_conv(st: &mut State, w: u32, fl: &mut u32) -> R<()> {
    let d = w & 31;
    let n = (w >> 5) & 31;
    let sf = w >> 31 != 0;
    let scale = (w >> 10) & 63;
    let fbits = 64 - scale;
    let rmode = (w >> 19) & 3;
    let opc = (w >> 16) & 7;
    let bits = if sf { 64 } else { 32 };
    if !sf && scale < 32 {
        return Err(Undefined);
    }
    let (f, es) = ftype(w)?;
    match (rmode, opc) {
        (0, 2) | (0, 3) => {
            let r = soft::from_int_scaled(f, xr(st, n), opc == 2, bits, fbits, fl);
            set_s(st, d, es, r);
            Ok(())
        }
        (3, 0) | (3, 1) => {
            let a = vs(st, n, es);
            let r = soft::to_int_scaled(f, a, opc == 0, bits, fbits, Rounding::Trunc, fl);
            setx(st, d, r, sf);
            Ok(())
        }
        _ => Err(Undefined),
    }
}

// ------------------------------------------------------------------
// AdvSIMD vector
// ------------------------------------------------------------------
fn vector(st: &mut State, w: u32, fl: &mut u32, qc: &mut bool) -> R<()> {
    let q = w & (1 << 30) != 0;
    if w & 0x9fe0_8400 == 0x0e00_0400 {
        return copy(st, w);
    }
    if w & 0xbf20_8c00 == 0x0e00_0800 {
        return permute(st, w);
    }
    if w & 0xbfe0_8400 == 0x2e00_0000 {
        // EXT
        let d = w & 31;
        let n = (w >> 5) & 31;
        let m = (w >> 16) & 31;
        let pos = (w >> 11) & 15;
        let (lo, hi) = (st.v[n as usize], st.v[m as usize]);
        let r = if q {
            if pos == 0 {
                lo
            } else {
                (lo >> (8 * pos)) | (hi << (128 - 8 * pos))
            }
        } else {
            if pos >= 8 {
                return Err(Undefined);
            }
            let cat = (lo & u128::from(u64::MAX)) | ((hi & u128::from(u64::MAX)) << 64);
            (cat >> (8 * pos)) & u128::from(u64::MAX)
        };
        finish(st, d, r, q);
        return Ok(());
    }
    if w & 0xbfe0_8c00 == 0x0e00_0000 {
        // TBL/TBX
        let d = w & 31;
        let n = (w >> 5) & 31;
        let m = (w >> 16) & 31;
        let len = ((w >> 13) & 3) + 1;
        let tbx = w & (1 << 12) != 0;
        let mut table = Vec::with_capacity(16 * len as usize);
        for i in 0..len {
            table.extend_from_slice(&st.v[((n + i) % 32) as usize].to_le_bytes());
        }
        let idx = st.v[m as usize].to_le_bytes();
        let old = st.v[d as usize].to_le_bytes();
        let mut out = [0u8; 16];
        let lanes = if q { 16 } else { 8 };
        for i in 0..lanes {
            let k = idx[i] as usize;
            out[i] = if k < table.len() {
                table[k]
            } else if tbx {
                old[i]
            } else {
                0
            };
        }
        finish(st, d, u128::from_le_bytes(out), q);
        return Ok(());
    }
    if w & 0x9ff8_0400 == 0x0f00_0400 {
        return modified_imm(st, w);
    }
    if w & 0x9f80_0400 == 0x0f00_0400 {
        return shift_imm(st, w, false, fl, qc);
    }
    if w & 0x9f00_0400 == 0x0f00_0000 {
        return by_element(st, w, false, fl, qc);
    }
    if w & 0x9f20_0400 == 0x0e20_0400 {
        return three_same(st, w, false, fl, qc);
    }
    if w & 0x9f60_c400 == 0x0e40_0400 {
        return three_same_fp16(st, w, fl);
    }
    if w & 0x9f20_0c00 == 0x0e20_0000 {
        return three_diff(st, w, qc);
    }
    if w & 0x9f7e_0c00 == 0x0e78_0800 {
        return two_misc_h(st, w, false, true, fl, qc);
    }
    if w & 0x9f3e_0c00 == 0x0e20_0800 {
        return two_misc(st, w, false, fl, qc);
    }
    if w & 0x9f3e_0c00 == 0x0e30_0800 {
        return across(st, w, fl);
    }
    if w & 0xff3e_0c00 == 0x4e28_0800 {
        return aes(st, w);
    }
    if w & 0x9fe0_0400 == 0x0e80_0400 && (w >> 10) & 0x1f >= 0x10 {
        return Err(Undefined);
    }
    if w & 0x9f20_fc00 == 0x0e00_9400 {
        return dot(st, w);
    }
    if w & 0xbf20_f400 == 0x2e00_8400 {
        return rdml(st, w, false, qc);
    }
    Err(Undefined)
}

fn copy(st: &mut State, w: u32) -> R<()> {
    let q = w & (1 << 30) != 0;
    let op = w & (1 << 29) != 0;
    let imm5 = (w >> 16) & 31;
    let imm4 = (w >> 11) & 15;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let size = imm5.trailing_zeros();
    if size > 3 {
        return Err(Undefined);
    }
    let es = 8 << size;
    let idx = imm5 >> (size + 1);
    if op {
        // INS (element)
        let src = imm4 >> size;
        let x = lane(st.v[n as usize], es, src);
        let mut v = st.v[d as usize];
        put(&mut v, es, idx, x);
        st.v[d as usize] = v;
        return Ok(());
    }
    match imm4 {
        0 => {
            if size == 3 && !q {
                return Err(Undefined);
            }
            let x = lane(st.v[n as usize], es, idx);
            let mut v = 0u128;
            for i in 0..(if q { 128 } else { 64 }) / es {
                put(&mut v, es, i, x);
            }
            finish(st, d, v, q);
        }
        1 => {
            if size == 3 && !q {
                return Err(Undefined);
            }
            let x = xr(st, n);
            let mut v = 0u128;
            for i in 0..(if q { 128 } else { 64 }) / es {
                put(&mut v, es, i, x);
            }
            finish(st, d, v, q);
        }
        3 if q => {
            let mut v = st.v[d as usize];
            put(&mut v, es, idx, xr(st, n));
            st.v[d as usize] = v;
        }
        5 | 7 => {
            let x = lane(st.v[n as usize], es, idx);
            if imm4 == 5 {
                if size > 2 - u32::from(!q) {
                    return Err(Undefined);
                }
                setx(st, d, sext(x, es), q);
            } else {
                if (size == 3) != q {
                    return Err(Undefined);
                }
                setx(st, d, x, q);
            }
        }
        _ => return Err(Undefined),
    }
    Ok(())
}

fn permute(st: &mut State, w: u32) -> R<()> {
    let q = w & (1 << 30) != 0;
    let size = (w >> 22) & 3;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let m = (w >> 16) & 31;
    let es = 8 << size;
    if size == 3 && !q {
        return Err(Undefined);
    }
    let lanes = (if q { 128 } else { 64 }) / es;
    let (a, b) = (st.v[n as usize], st.v[m as usize]);
    let opc = (w >> 12) & 7;
    let part = u32::from(opc & 4 != 0);
    let mut r = 0u128;
    let half = lanes / 2;
    for i in 0..lanes {
        let x = match opc & 3 {
            1 => {
                // UZP
                let k = 2 * i + part;
                if k < lanes {
                    lane(a, es, k)
                } else {
                    lane(b, es, k - lanes)
                }
            }
            2 => {
                // TRN
                let pair = i / 2;
                if i % 2 == 0 {
                    lane(a, es, 2 * pair + part)
                } else {
                    lane(b, es, 2 * pair + part)
                }
            }
            3 => {
                // ZIP
                let base = part * half;
                let k = base + i / 2;
                if i % 2 == 0 {
                    lane(a, es, k)
                } else {
                    lane(b, es, k)
                }
            }
            _ => return Err(Undefined),
        };
        put(&mut r, es, i, x);
    }
    finish(st, d, r, q);
    Ok(())
}

#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]
pub(crate) fn expand_imm_pub(op: u32, cmode: u32, imm8: u64) -> Option<u64> {
    expand_simd_imm(op, cmode, imm8).ok()
}

fn expand_simd_imm(op: u32, cmode: u32, imm8: u64) -> R<u64> {
    let i = imm8;
    Ok(match cmode >> 1 {
        0 => i | i << 32,
        1 => (i << 8) | (i << 40),
        2 => (i << 16) | (i << 48),
        3 => (i << 24) | (i << 56),
        4 => {
            let h = i;
            h | h << 16 | h << 32 | h << 48
        }
        5 => {
            let h = i << 8;
            h | h << 16 | h << 32 | h << 48
        }
        6 => {
            let s = if cmode & 1 == 0 {
                (i << 8) | 0xff
            } else {
                (i << 16) | 0xffff
            };
            s | s << 32
        }
        _ => {
            if cmode & 1 == 0 && op == 0 {
                let mut r = 0u64;
                for k in 0..8 {
                    r |= i << (8 * k);
                }
                r
            } else if cmode & 1 == 0 {
                let mut r = 0u64;
                for k in 0..8 {
                    if (i >> k) & 1 != 0 {
                        r |= 0xff << (8 * k);
                    }
                }
                r
            } else if op == 0 {
                // FMOV vector single
                let s = F32.expand_imm(i as u8);
                s | s << 32
            } else {
                F64.expand_imm(i as u8)
            }
        }
    })
}

fn modified_imm(st: &mut State, w: u32) -> R<()> {
    let q = w & (1 << 30) != 0;
    let op = (w >> 29) & 1;
    let cmode = (w >> 12) & 15;
    let o2 = (w >> 11) & 1;
    let d = w & 31;
    let imm8 = u64::from(((w >> 16) & 7) << 5 | ((w >> 5) & 31));
    if o2 != 0 {
        // FMOV half-precision
        if op != 0 || cmode != 15 {
            return Err(Undefined);
        }
        let h = F16.expand_imm(imm8 as u8);
        let v = h | h << 16 | h << 32 | h << 48;
        finish(st, d, u128::from(v) | u128::from(v) << 64, q);
        return Ok(());
    }
    if cmode == 15 && op == 1 && !q {
        return Err(Undefined);
    }
    let imm = expand_simd_imm(op, cmode, imm8)?;
    let imm128 = u128::from(imm) | u128::from(imm) << 64;
    let old = st.v[d as usize];
    // ORR/BIC forms: cmode 0xx1 / 10x1
    let orr_bic = cmode < 12 && cmode & 1 == 1;
    let r = if orr_bic {
        if op == 0 { old | imm128 } else { old & !imm128 }
    } else if op == 1 && cmode != 14 && cmode != 15 {
        !imm128 // MVNI
    } else {
        imm128
    };
    finish(st, d, r, q);
    Ok(())
}

fn elems(q: bool, es: u32) -> u32 {
    (if q { 128 } else { 64 }) / es
}

fn shift_imm(st: &mut State, w: u32, scalar: bool, fl: &mut u32, qc: &mut bool) -> R<()> {
    let q = w & (1 << 30) != 0 || scalar;
    let u = w & (1 << 29) != 0;
    let immh = (w >> 19) & 15;
    let immb = (w >> 16) & 7;
    let opc = (w >> 11) & 31;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let hs = 31 - immh.leading_zeros(); // highest set bit
    let es = 8u32 << hs;
    let immhb = (immh << 3) | immb;
    let right = 2 * es - immhb; // for right shifts
    let left = immhb - es;
    let a = st.v[n as usize];
    let mut r = 0u128;
    let narrow = matches!(opc, 16..=19);
    let long = opc == 20;
    if scalar && es != 64 && !matches!(opc, 14 | 12 | 16..=19 | 28 | 31) {
        return Err(Undefined);
    }
    let lanes = if scalar { 1 } else { elems(q, es) };
    if long || narrow {
        // es is the narrow size; source/dest are 2*es wide for narrow.
        if hs == 3 {
            return Err(Undefined);
        }
        let part = u32::from(w & (1 << 30) != 0 && !scalar);
        let nl = if scalar { 1 } else { 64 / es };
        if long {
            for i in 0..nl {
                let x = lane(a, es, i + part * nl);
                let x = if u { x } else { sx(x, es) as u64 };
                put(&mut r, 2 * es, i, x << left);
            }
            st.v[d as usize] = r;
            return Ok(());
        }
        // narrowing: source element 2*es, shift right by `right`
        let mut res = if !scalar && part == 1 {
            st.v[d as usize] & u128::from(u64::MAX)
        } else {
            0
        };
        for i in 0..nl {
            let x = lane(a, 2 * es, i);
            let round = opc & 1 == 1;
            let signed_src = !((opc == 16 || opc == 17) && !u) && !((opc == 18 || opc == 19) && u);
            let val: i128 = if signed_src {
                i128::from(sx(x, 2 * es))
            } else {
                i128::from(x)
            };
            let shifted = if round {
                (val + (1i128 << (right - 1))) >> right
            } else {
                val >> right
            };
            let out = match (opc, u) {
                (16 | 17, false) => shifted as u64 & mask(es),
                (16 | 17, true) | (18 | 19, true) => sat_u(shifted, es, qc),
                _ => sat_s(shifted, es, qc),
            };
            put(&mut res, es, i + part * nl, out);
        }
        if scalar {
            st.v[d as usize] = res & u128::from(mask(es));
        } else if part == 0 {
            st.v[d as usize] = res & u128::from(u64::MAX);
        } else {
            st.v[d as usize] = res;
        }
        return Ok(());
    }
    if !scalar && hs == 3 && !q {
        return Err(Undefined);
    }
    let old = st.v[d as usize];
    for i in 0..lanes {
        let x = lane(a, es, i);
        let val = if u {
            i128::from(x)
        } else {
            i128::from(sx(x, es))
        };
        let out = match opc {
            0 | 2 | 4 | 6 => {
                let sh = if opc >= 4 {
                    (val + (1i128 << (right - 1))) >> right
                } else {
                    val >> right
                };
                let sh = sh as u64 & mask(es);
                if opc == 2 || opc == 6 {
                    lane(old, es, i).wrapping_add(sh) & mask(es)
                } else {
                    sh
                }
            }
            8 if u => {
                // SRI
                let m = if right == es { 0 } else { mask(es) >> right };
                (lane(old, es, i) & !m) | ((x >> right.min(63)) & m)
            }
            10 => {
                let sh = (x << left) & mask(es);
                if u {
                    // SLI
                    let m = (mask(es) << left) & mask(es);
                    (lane(old, es, i) & !m) | sh
                } else {
                    sh
                }
            }
            12 if u => sat_u(i128::from(sx(x, es)) << left, es, qc), // SQSHLU
            14 => {
                if u {
                    sat_u(val << left, es, qc)
                } else {
                    sat_s(val << left, es, qc)
                }
            }
            28 => {
                // SCVTF/UCVTF fixed
                if es < 16 {
                    return Err(Undefined);
                }
                soft::from_int_scaled(fmt(es), if u { x } else { sext(x, es) }, !u, 64, right, fl)
            }
            31 => {
                if es < 16 {
                    return Err(Undefined);
                }
                soft::to_int_scaled(fmt(es), x, !u, es, right, Rounding::Trunc, fl)
            }
            _ => return Err(Undefined),
        };
        put(&mut r, es, i, out);
    }
    if scalar {
        st.v[d as usize] = r & u128::from(mask(es));
    } else {
        finish(st, d, r, q);
    }
    Ok(())
}

fn fpu_lane_op(f: Format, op: u32, a: u64, b: u64, acc: u64, fl: &mut u32) -> R<u64> {
    Ok(match op {
        0 => soft::add(f, a, b, false, fl),
        1 => soft::add(f, a, b, true, fl),
        2 => soft::mul(f, a, b, fl),
        3 => soft::div(f, a, b, fl),
        4 => soft::mul_add(f, acc, a, b, fl),
        5 => soft::mul_add(f, acc, soft::neg(f, a), b, fl),
        _ => return Err(Undefined),
    })
}

fn three_same(st: &mut State, w: u32, scalar: bool, fl: &mut u32, qc: &mut bool) -> R<()> {
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let size = (w >> 22) & 3;
    let opc = (w >> 11) & 31;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let m = (w >> 16) & 31;
    let (a, b, old) = (st.v[n as usize], st.v[m as usize], st.v[d as usize]);
    if opc >= 0x18 {
        // FP three-same
        let sz = size & 1;
        let hi = size >> 1;
        let es = if sz == 1 { 64 } else { 32 };
        if sz == 1 && !q && !scalar {
            return Err(Undefined);
        }
        let f = fmt(es);
        let lanes = if scalar { 1 } else { elems(q, es) };
        let pairwise = u && matches!((opc, hi), (0x18, _) | (0x1a, 0) | (0x1e, _));
        let mut r = 0u128;
        for i in 0..lanes {
            let (x, y) = if pairwise {
                let k = 2 * i;
                let src = |k: u32| {
                    if k < lanes {
                        lane(a, es, k)
                    } else {
                        lane(b, es, k - lanes)
                    }
                };
                (src(k), src(k + 1))
            } else {
                (lane(a, es, i), lane(b, es, i))
            };
            let acc = lane(old, es, i);
            let all = mask(es);
            let out = match (opc, u, hi) {
                (0x18, _, 0) => soft::min_max_num(f, x, y, true, fl),
                (0x18, _, 1) => soft::min_max_num(f, x, y, false, fl),
                (0x19, false, 0) => fpu_lane_op(f, 4, x, y, acc, fl)?,
                (0x19, false, 1) => fpu_lane_op(f, 5, x, y, acc, fl)?,
                (0x1a, false, 0) | (0x1a, true, 0) => soft::add(f, x, y, false, fl),
                (0x1a, false, 1) => soft::add(f, x, y, true, fl),
                (0x1a, true, 1) => soft::abs(f, soft::add(f, x, y, true, fl)),
                (0x1b, false, 0) => fmulx(f, x, y, fl),
                (0x1b, true, 0) => soft::mul(f, x, y, fl),
                (0x1c, false, 0) => all * u64::from(fcompare(f, x, y, 0, fl)),
                (0x1c, true, 0) => all * u64::from(fcompare(f, x, y, 1, fl)),
                (0x1c, true, 1) => all * u64::from(fcompare(f, x, y, 2, fl)),
                (0x1d, true, 0) => {
                    all * u64::from(fcompare(f, soft::abs(f, x), soft::abs(f, y), 1, fl))
                }
                (0x1d, true, 1) => {
                    all * u64::from(fcompare(f, soft::abs(f, x), soft::abs(f, y), 2, fl))
                }
                (0x1e, _, 0) => fmax(f, x, y, true, fl),
                (0x1e, _, 1) => fmax(f, x, y, false, fl),
                (0x1f, false, 0) => frecps(f, x, y, false, fl),
                (0x1f, false, 1) => frecps(f, x, y, true, fl),
                (0x1f, true, 0) => soft::div(f, x, y, fl),
                _ => return Err(Undefined),
            };
            put(&mut r, es, i, out);
        }
        if scalar {
            st.v[d as usize] = r & u128::from(mask(es));
        } else {
            finish(st, d, r, q);
        }
        return Ok(());
    }
    if opc == 3 {
        // logical
        let r = match (u, size) {
            (false, 0) => a & b,
            (false, 1) => a & !b,
            (false, 2) => a | b,
            (false, _) => a | !b,
            (true, 0) => a ^ b,
            (true, 1) => (old & a) | (!old & b), // BSL
            (true, 2) => (old & !b) | (a & b),   // BIT
            (true, _) => (old & b) | (a & !b),   // BIF
        };
        finish(st, d, r, q);
        return Ok(());
    }
    let es = 8u32 << size;
    if size == 3 && !q && !scalar {
        return Err(Undefined);
    }
    let lanes = if scalar { 1 } else { elems(q, es) };
    let mut r = 0u128;
    for i in 0..lanes {
        let (x, y) = if matches!(opc, 0x14 | 0x15 | 0x17) {
            let k = 2 * i;
            let src = |k: u32| {
                if k < lanes {
                    lane(a, es, k)
                } else {
                    lane(b, es, k - lanes)
                }
            };
            (src(k), src(k + 1))
        } else {
            (lane(a, es, i), lane(b, es, i))
        };
        let (sx_, sy) = (i128::from(sx(x, es)), i128::from(sx(y, es)));
        let (ux, uy) = (i128::from(x), i128::from(y));
        let (vx, vy) = if u { (ux, uy) } else { (sx_, sy) };
        let all = mask(es);
        let acc = lane(old, es, i);
        let out = match opc {
            0 => ((vx + vy) >> 1) as u64 & all,
            1 => {
                if u {
                    sat_u(vx + vy, es, qc)
                } else {
                    sat_s(vx + vy, es, qc)
                }
            }
            2 => ((vx + vy + 1) >> 1) as u64 & all,
            4 => ((vx - vy) >> 1) as u64 & all,
            5 => {
                if u {
                    sat_u(vx - vy, es, qc)
                } else {
                    sat_s(vx - vy, es, qc)
                }
            }
            6 => all * u64::from(vx > vy),
            7 => all * u64::from(vx >= vy),
            8..=11 => {
                // SSHL/USHL, SQSHL/UQSHL, SRSHL/URSHL, SQRSHL/UQRSHL
                let sh = sx(y & 0xff, 8);
                let round = opc & 2 != 0;
                let sat = opc & 1 != 0;
                let v = vx;
                let res: i128 = if sh >= 0 {
                    if sh >= 128 { 0 } else { v << sh.min(127) }
                } else {
                    let s = (-sh).min(127) as u32;
                    if round {
                        (v + (1i128 << (s - 1))) >> s
                    } else {
                        v >> s
                    }
                };
                let res = if sh >= 0 && sh as u32 > es && v != 0 && !sat {
                    0
                } else {
                    res
                };
                if sat {
                    let big = if sh >= 64 && v != 0 {
                        if v < 0 { i128::MIN / 2 } else { i128::MAX / 2 }
                    } else {
                        res
                    };
                    if u {
                        sat_u(big, es, qc)
                    } else {
                        sat_s(big, es, qc)
                    }
                } else {
                    res as u64 & all
                }
            }
            12 => vx.max(vy) as u64 & all,
            13 => vx.min(vy) as u64 & all,
            14 => (vx - vy).unsigned_abs() as u64 & all,
            15 => acc.wrapping_add((vx - vy).unsigned_abs() as u64) & all,
            16 => {
                if u {
                    x.wrapping_sub(y) & all
                } else {
                    x.wrapping_add(y) & all
                }
            }
            17 => {
                if u {
                    all * u64::from(x == y)
                } else {
                    all * u64::from(x & y != 0)
                }
            }
            18 => {
                let p = x.wrapping_mul(y);
                if u {
                    acc.wrapping_sub(p) & all
                } else {
                    acc.wrapping_add(p) & all
                }
            }
            19 => {
                if u {
                    if size != 0 {
                        return Err(Undefined);
                    }
                    pmul8(x, y)
                } else {
                    x.wrapping_mul(y) & all
                }
            }
            20 => vx.max(vy) as u64 & all,
            21 => vx.min(vy) as u64 & all,
            22 => {
                // SQDMULH / SQRDMULH
                let p = 2 * sx_ * sy;
                let p = if u { p + (1i128 << (es - 1)) } else { p };
                sat_s(p >> es, es, qc)
            }
            23 if !u => x.wrapping_add(y) & all,
            _ => return Err(Undefined),
        };
        put(&mut r, es, i, out);
    }
    if scalar {
        st.v[d as usize] = r & u128::from(mask(es));
    } else {
        finish(st, d, r, q);
    }
    Ok(())
}

fn fmulx(f: Format, a: u64, b: u64, fl: &mut u32) -> u64 {
    if (is_inf(f, a) && is_zero(f, b)) || (is_zero(f, a) && is_inf(f, b)) {
        if is_nan(f, a) || is_nan(f, b) {
            return soft::mul(f, a, b, fl);
        }
        let sign = (a ^ b) & f.sign_bit();
        return f.expand_imm(0x00) | sign; // 2.0 with sign
    }
    soft::mul(f, a, b, fl)
}

fn pmul8(x: u64, y: u64) -> u64 {
    let mut r = 0u64;
    for i in 0..8 {
        if (y >> i) & 1 != 0 {
            r ^= x << i;
        }
    }
    r & 0xff
}

fn clmul(x: u64, y: u64) -> u128 {
    let mut r = 0u128;
    for i in 0..64 {
        if (y >> i) & 1 != 0 {
            r ^= u128::from(x) << i;
        }
    }
    r
}

fn three_same_fp16(st: &mut State, w: u32, fl: &mut u32) -> R<()> {
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let a_bit = (w >> 23) & 1;
    let opc = (w >> 11) & 7;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let m = (w >> 16) & 31;
    let f = F16;
    let (a, b, old) = (st.v[n as usize], st.v[m as usize], st.v[d as usize]);
    let lanes = elems(q, 16);
    let mut r = 0u128;
    for i in 0..lanes {
        let (x, y) = if u && matches!((opc, a_bit), (0, _) | (2, 0) | (6, _)) {
            let k = 2 * i;
            let src = |k: u32| {
                if k < lanes {
                    lane(a, 16, k)
                } else {
                    lane(b, 16, k - lanes)
                }
            };
            (src(k), src(k + 1))
        } else {
            (lane(a, 16, i), lane(b, 16, i))
        };
        let acc = lane(old, 16, i);
        let out = match (opc, u, a_bit) {
            (0, _, 0) => soft::min_max_num(f, x, y, true, fl),
            (0, _, 1) => soft::min_max_num(f, x, y, false, fl),
            (1, false, 0) => soft::mul_add(f, acc, x, y, fl),
            (1, false, 1) => soft::mul_add(f, acc, soft::neg(f, x), y, fl),
            (2, _, 0) => soft::add(f, x, y, false, fl),
            (2, false, 1) => soft::add(f, x, y, true, fl),
            (2, true, 1) => soft::abs(f, soft::add(f, x, y, true, fl)),
            (3, false, 0) => fmulx(f, x, y, fl),
            (3, true, 0) => soft::mul(f, x, y, fl),
            (4, false, 0) => 0xffff * u64::from(fcompare(f, x, y, 0, fl)),
            (4, true, 0) => 0xffff * u64::from(fcompare(f, x, y, 1, fl)),
            (4, true, 1) => 0xffff * u64::from(fcompare(f, x, y, 2, fl)),
            (5, true, 0) => {
                0xffff * u64::from(fcompare(f, soft::abs(f, x), soft::abs(f, y), 1, fl))
            }
            (5, true, 1) => {
                0xffff * u64::from(fcompare(f, soft::abs(f, x), soft::abs(f, y), 2, fl))
            }
            (6, _, 0) => fmax(f, x, y, true, fl),
            (6, _, 1) => fmax(f, x, y, false, fl),
            (7, true, 0) => soft::div(f, x, y, fl),
            (7, false, 0) => frecps(f, x, y, false, fl),
            (7, false, 1) => frecps(f, x, y, true, fl),
            _ => return Err(Undefined),
        };
        put(&mut r, 16, i, out);
    }
    finish(st, d, r, q);
    Ok(())
}

fn three_diff(st: &mut State, w: u32, qc: &mut bool) -> R<()> {
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let size = (w >> 22) & 3;
    let opc = (w >> 12) & 15;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let m = (w >> 16) & 31;
    let (a, b, old) = (st.v[n as usize], st.v[m as usize], st.v[d as usize]);
    if opc == 14 {
        // PMULL / PMULL2
        let part = u32::from(q);
        let r = match size {
            0 => {
                let mut r = 0u128;
                for i in 0..8 {
                    let x = lane(a, 8, i + 8 * part);
                    let y = lane(b, 8, i + 8 * part);
                    put(&mut r, 16, i, clmul(x, y) as u64);
                }
                r
            }
            3 => clmul(lane(a, 64, part), lane(b, 64, part)),
            _ => return Err(Undefined),
        };
        st.v[d as usize] = r;
        return Ok(());
    }
    if size == 3 {
        return Err(Undefined);
    }
    let es = 8u32 << size;
    let part = u32::from(q);
    let nl = 64 / es;
    let wide = 2 * es;
    let ext = |v: u64, e: u32| -> i128 {
        if u {
            i128::from(v)
        } else {
            i128::from(sx(v, e))
        }
    };
    if matches!(opc, 4 | 6) {
        // ADDHN/RADDHN/SUBHN/RSUBHN: narrow high half
        let mut r = if part == 1 {
            old & u128::from(u64::MAX)
        } else {
            0
        };
        for i in 0..nl {
            let x = lane(a, wide, i);
            let y = lane(b, wide, i);
            let mut s = if opc == 4 {
                x.wrapping_add(y)
            } else {
                x.wrapping_sub(y)
            } as u128
                & u128::from(mask(wide));
            if u {
                s += 1u128 << (es - 1);
            }
            put(&mut r, es, i + part * nl, (s >> es) as u64);
        }
        st.v[d as usize] = r;
        return Ok(());
    }
    let mut r = 0u128;
    for i in 0..nl {
        let y = ext(lane(b, es, i + part * nl), es);
        let x = if opc == 1 || opc == 3 {
            ext(lane(a, wide, i), wide)
        } else {
            ext(lane(a, es, i + part * nl), es)
        };
        let acc = lane(old, wide, i);
        let am = mask(wide);
        let out = match opc {
            0 | 1 => (x + y) as u64 & am,
            2 | 3 => (x - y) as u64 & am,
            5 => acc.wrapping_add((x - y).unsigned_abs() as u64) & am,
            7 => (x - y).unsigned_abs() as u64 & am,
            8 => acc.wrapping_add((x * y) as u64) & am,
            10 => acc.wrapping_sub((x * y) as u64) & am,
            12 => (x * y) as u64 & am,
            9 | 11 | 13 if !u => {
                let p = sat_s(2 * x * y, wide, qc);
                match opc {
                    9 => sat_s(
                        i128::from(sx(acc, wide)) + i128::from(sx(p, wide)),
                        wide,
                        qc,
                    ),
                    11 => sat_s(
                        i128::from(sx(acc, wide)) - i128::from(sx(p, wide)),
                        wide,
                        qc,
                    ),
                    _ => p,
                }
            }
            _ => return Err(Undefined),
        };
        put(&mut r, wide, i, out);
    }
    st.v[d as usize] = r;
    Ok(())
}

fn two_misc(st: &mut State, w: u32, scalar: bool, fl: &mut u32, qc: &mut bool) -> R<()> {
    two_misc_h(st, w, scalar, false, fl, qc)
}

/// `half`: the FP16 two-register-miscellaneous encoding (size field a:1).
fn two_misc_h(
    st: &mut State,
    w: u32,
    scalar: bool,
    half: bool,
    fl: &mut u32,
    qc: &mut bool,
) -> R<()> {
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let size = (w >> 22) & 3;
    let opc = (w >> 12) & 31;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let a = st.v[n as usize];
    let old = st.v[d as usize];
    // FP group: opcodes 0x0c-0x0f with size<1>=1, and 0x16-0x1f
    let fp = matches!(opc, 0x0c..=0x0f) && size >> 1 == 1 || matches!(opc, 0x16..=0x1f) || half;
    if half && matches!(opc, 0x16 | 0x17) {
        return Err(Undefined);
    }
    if fp && !(opc == 0x16 || opc == 0x17) {
        let sz = size & 1;
        let hi = size >> 1;
        let es = if half {
            16
        } else if sz == 1 {
            64
        } else {
            32
        };
        if !half && sz == 1 && !q && !scalar {
            return Err(Undefined);
        }
        let f = fmt(es);
        let lanes = if scalar { 1 } else { elems(q, es) };
        let mut r = 0u128;
        for i in 0..lanes {
            let x = lane(a, es, i);
            let all = mask(es);
            let out = match (opc, u, hi) {
                (0x0c, false, 1) => all * u64::from(fcompare(f, x, 0, 2, fl)),
                (0x0c, true, 1) => all * u64::from(fcompare(f, x, 0, 1, fl)),
                (0x0d, false, 1) => all * u64::from(fcompare(f, x, 0, 0, fl)),
                (0x0d, true, 1) => all * u64::from(fcompare(f, 0, x, 1, fl)),
                (0x0e, false, 1) => all * u64::from(fcompare(f, 0, x, 2, fl)),
                (0x0f, false, 1) => soft::abs(f, x),
                (0x0f, true, 1) => soft::neg(f, x),
                (0x18, false, 0) => frint(f, x, Rounding::Nearest, false, fl),
                (0x18, false, 1) => frint(f, x, Rounding::Ceil, false, fl),
                (0x19, false, 0) => frint(f, x, Rounding::Floor, false, fl),
                (0x19, false, 1) => frint(f, x, Rounding::Trunc, false, fl),
                (0x18, true, 0) => frint(f, x, Rounding::Away, false, fl),
                (0x19, true, 0) => frint(f, x, rmode_round(fpcr_rmode(st)), true, fl),
                (0x19, true, 1) => frint(f, x, rmode_round(fpcr_rmode(st)), false, fl),
                (0x1a, _, 0) => soft::to_int(f, x, !u, es, Rounding::Nearest, fl),
                (0x1a, _, 1) => soft::to_int(f, x, !u, es, Rounding::Ceil, fl),
                (0x1b, _, 0) => soft::to_int(f, x, !u, es, Rounding::Floor, fl),
                (0x1b, _, 1) => soft::to_int(f, x, !u, es, Rounding::Trunc, fl),
                (0x1c, _, 0) => soft::to_int(f, x, !u, es, Rounding::Away, fl),
                (0x1d, _, 0) => soft::from_int(f, if u { x } else { sext(x, es) }, !u, 64, fl),
                (0x1f, true, 1) => soft::sqrt(f, x, fl),
                (0x1c, false, 1) if es == 32 && !scalar => urecpe(x as u32),
                (0x1c, true, 1) if es == 32 && !scalar => ursqrte(x as u32),
                (0x1d, false, 1) => frecpe(f, x, fl),
                (0x1d, true, 1) => frsqrte(f, x, fl),
                (0x1f, false, 1) if scalar => frecpx(f, x, fl),
                (0x1e, _, 0) => frint_n(
                    f,
                    x,
                    if u {
                        rmode_round(fpcr_rmode(st))
                    } else {
                        Rounding::Trunc
                    },
                    32,
                    fl,
                ),
                (0x1f, _, 0) => frint_n(
                    f,
                    x,
                    if u {
                        rmode_round(fpcr_rmode(st))
                    } else {
                        Rounding::Trunc
                    },
                    64,
                    fl,
                ),
                _ => return Err(Undefined),
            };
            put(&mut r, es, i, out);
        }
        if scalar {
            st.v[d as usize] = r & u128::from(mask(es));
        } else {
            finish(st, d, r, q);
        }
        return Ok(());
    }
    if opc == 0x16 || opc == 0x17 {
        // FCVTN/FCVTXN (narrow) and FCVTL (widen)
        let part = u32::from(q && !scalar);
        if opc == 0x17 {
            let (from, to, es) = if size & 1 == 0 {
                (F16, F32, 16)
            } else {
                (F32, F64, 32)
            };
            let nl = 64 / es;
            let mut r = 0u128;
            for i in 0..nl {
                put(
                    &mut r,
                    2 * es,
                    i,
                    soft::convert(from, to, lane(a, es, i + part * nl), fl),
                );
            }
            st.v[d as usize] = r;
        } else {
            let (from, to, es) = if size & 1 == 0 {
                (F32, F16, 16)
            } else {
                (F64, F32, 32)
            };
            if u && size & 1 == 0 {
                return Err(Undefined);
            }
            let nl = 64 / es;
            let mut r = if part == 1 {
                old & u128::from(u64::MAX)
            } else {
                0
            };
            for i in 0..nl {
                let x = lane(a, 2 * es, i);
                let y = if u {
                    fcvtxn(x, fl)
                } else {
                    soft::convert(from, to, x, fl)
                };
                put(&mut r, es, i + part * nl, y);
            }
            if scalar {
                st.v[d as usize] = r & u128::from(mask(es));
            } else {
                st.v[d as usize] = r;
            }
        }
        return Ok(());
    }
    let es = 8u32 << size;
    if matches!(opc, 0x12 | 0x14) {
        // XTN/SQXTUN/SQXTN/UQXTN
        if size == 3 {
            return Err(Undefined);
        }
        let part = u32::from(q && !scalar);
        let nl = if scalar { 1 } else { 64 / es };
        let mut r = if part == 1 {
            old & u128::from(u64::MAX)
        } else {
            0
        };
        for i in 0..nl {
            let x = lane(a, 2 * es, i);
            let out = match (opc, u) {
                (0x12, false) => x & mask(es),
                (0x12, true) => sat_u(i128::from(sx(x, 2 * es)), es, qc),
                (0x14, false) => sat_s(i128::from(sx(x, 2 * es)), es, qc),
                _ => sat_u(i128::from(x), es, qc),
            };
            put(&mut r, es, i + part * nl, out);
        }
        st.v[d as usize] = if scalar { r & u128::from(mask(es)) } else { r };
        return Ok(());
    }
    if opc == 0x13 && u {
        // SHLL
        if size == 3 {
            return Err(Undefined);
        }
        let part = u32::from(q);
        let nl = 64 / es;
        let mut r = 0u128;
        for i in 0..nl {
            put(&mut r, 2 * es, i, lane(a, es, i + part * nl) << es);
        }
        st.v[d as usize] = r;
        return Ok(());
    }
    if matches!(opc, 2 | 6) {
        // SADDLP/UADDLP/SADALP/UADALP
        if size == 3 {
            return Err(Undefined);
        }
        let nl = elems(q, 2 * es);
        let mut r = 0u128;
        for i in 0..nl {
            let x = lane(a, es, 2 * i);
            let y = lane(a, es, 2 * i + 1);
            let s = if u {
                x + y
            } else {
                (sx(x, es) + sx(y, es)) as u64
            };
            let s = if opc == 6 {
                s.wrapping_add(lane(old, 2 * es, i))
            } else {
                s
            };
            put(&mut r, 2 * es, i, s);
        }
        finish(st, d, r, q);
        return Ok(());
    }
    if size == 3 && !q && !scalar {
        return Err(Undefined);
    }
    // NOT and RBIT encode their variant in `size` but work on bytes.
    let es = if opc == 5 && u { 8 } else { es };
    let lanes = if scalar { 1 } else { elems(q, es) };
    let mut r = 0u128;
    for i in 0..lanes {
        let x = lane(a, es, i);
        let s = i128::from(sx(x, es));
        let all = mask(es);
        let out = match (opc, u) {
            (0, false) => {
                // REV64
                if es == 64 {
                    return Err(Undefined);
                }
                let per = 64 / es;
                lane(a, es, (i / per) * per + (per - 1 - i % per))
            }
            (0, true) => {
                if es >= 32 {
                    return Err(Undefined);
                }
                let per = 32 / es;
                lane(a, es, (i / per) * per + (per - 1 - i % per))
            }
            (1, false) => {
                if es != 8 {
                    return Err(Undefined);
                }
                lane(a, 8, i ^ 1)
            }
            (3, _) => {
                // SUQADD / USQADD
                let acc = lane(old, es, i);
                if u {
                    sat_u(i128::from(acc) + s, es, qc)
                } else {
                    sat_s(i128::from(sx(acc, es)) + i128::from(x), es, qc)
                }
            }
            (4, false) => {
                // CLS
                let y = ((x ^ (x << 1)) & all) | 1;
                u64::from(y.leading_zeros() - (64 - es))
            }
            (4, true) => u64::from(x.leading_zeros() - (64 - es)),
            (5, false) => {
                if es != 8 {
                    return Err(Undefined);
                }
                u64::from(x.count_ones())
            }
            (5, true) => match size {
                0 => !x & 0xff,
                1 => u64::from((x as u8).reverse_bits()),
                _ => return Err(Undefined),
            },
            (7, _) => {
                if u {
                    sat_s(-s, es, qc)
                } else {
                    sat_s(s.abs(), es, qc)
                }
            }
            (8, false) => all * u64::from(s > 0),
            (8, true) => all * u64::from(s >= 0),
            (9, false) => all * u64::from(s == 0),
            (9, true) => all * u64::from(s <= 0),
            (10, false) => all * u64::from(s < 0),
            (11, false) => s.unsigned_abs() as u64 & all,
            (11, true) => (-s) as u64 & all,
            (0x1c, false) if size == 2 => {
                // URECPE
                urecpe(x as u32)
            }
            (0x1c, true) if size == 2 => ursqrte(x as u32),
            _ => return Err(Undefined),
        };
        put(&mut r, es, i, out);
    }
    if scalar {
        st.v[d as usize] = r & u128::from(mask(es));
    } else {
        finish(st, d, r, q);
    }
    Ok(())
}

fn recip_estimate(a: u64) -> u64 {
    let a = a * 2 + 1;
    let b = (1u64 << 19) / a;
    b.div_ceil(2)
}
fn rsqrt_estimate(a: u64) -> u64 {
    let a = if a < 256 {
        a * 2 + 1
    } else {
        ((a >> 1) << 1) * 2 + 2
    };
    let mut b = 512u64;
    while a * (b + 1) * (b + 1) < (1 << 28) {
        b += 1;
    }
    b.div_ceil(2)
}
fn urecpe(x: u32) -> u64 {
    if x >> 31 == 0 {
        0xffff_ffff
    } else {
        recip_estimate(u64::from(x >> 23)) << 23
    }
}
fn ursqrte(x: u32) -> u64 {
    if x >> 30 == 0 {
        0xffff_ffff
    } else {
        rsqrt_estimate(u64::from(x >> 23)) << 23
    }
}
/// (exponent bits, fraction bits)
fn fbits(f: Format) -> (u32, u32) {
    if f == F16 {
        (5, 10)
    } else if f == F32 {
        (8, 23)
    } else {
        (11, 52)
    }
}
fn frecpe(f: Format, a: u64, fl: &mut u32) -> u64 {
    let (e, fb) = fbits(f);
    let n = e + fb + 1;
    let sign = (a >> (n - 1)) & 1;
    if is_nan(f, a) {
        return soft::add(f, a, a, false, fl);
    }
    if is_inf(f, a) {
        return sign << (n - 1);
    }
    if is_zero(f, a) {
        *fl |= soft::DZC;
        return sign << (n - 1) | soft_exp_mask(f);
    }
    let exp_field = ((a >> fb) & ((1 << e) - 1)) as i64;
    let frac = a & ((1 << fb) - 1);
    // |value| < 2^-(bias+1)... per format: 2^-16, 2^-128, 2^-1024
    let tiny_exp = match n {
        16 => -16,
        32 => -128,
        _ => -1024,
    };
    let bias = (1i64 << (e - 1)) - 1;
    let unbiased = exp_field - bias;
    let tiny = if exp_field == 0 {
        // denormal: value = frac * 2^(1-bias-fb)
        let msb = 63 - i64::from(frac.leading_zeros());
        1 - bias - i64::from(fb) + msb < tiny_exp
    } else {
        unbiased < tiny_exp
    };
    if tiny {
        *fl |= soft::OFC | soft::IXC;
        return sign << (n - 1) | soft_exp_mask(f);
    }
    // 52-bit fraction view
    let mut fraction = frac << (52 - fb);
    let mut exp = exp_field;
    if exp == 0 {
        if (fraction >> 51) & 1 == 0 {
            exp = -1;
            fraction = (fraction & ((1 << 50) - 1)) << 2;
        } else {
            fraction = (fraction & ((1 << 51) - 1)) << 1;
        }
    }
    let scaled = (1 << 8) | ((fraction >> 44) & 0xff);
    let mut rexp = match n {
        16 => 29 - exp,
        32 => 253 - exp,
        _ => 2045 - exp,
    };
    let est = recip_estimate(scaled);
    let mut fr = (est & 0xff) << 44;
    if rexp == 0 {
        fr = (1 << 51) | (fr >> 1);
    } else if rexp == -1 {
        fr = (1 << 50) | (fr >> 2);
        rexp = 0;
    }
    sign << (n - 1) | ((rexp as u64) & ((1 << e) - 1)) << fb | fr >> (52 - fb)
}
fn frsqrte(f: Format, a: u64, fl: &mut u32) -> u64 {
    let (e, fb) = fbits(f);
    let n = e + fb + 1;
    let sign = (a >> (n - 1)) & 1;
    if is_nan(f, a) {
        return soft::add(f, a, a, false, fl);
    }
    if is_zero(f, a) {
        *fl |= soft::DZC;
        return sign << (n - 1) | soft_exp_mask(f);
    }
    if sign == 1 {
        *fl |= soft::IOC;
        return f.default_nan();
    }
    if is_inf(f, a) {
        return 0;
    }
    let mut exp = ((a >> fb) & ((1 << e) - 1)) as i64;
    let mut fraction = (a & ((1 << fb) - 1)) << (52 - fb);
    if exp == 0 {
        while (fraction >> 51) & 1 == 0 {
            fraction <<= 1;
            exp -= 1;
        }
        fraction = (fraction << 1) & ((1 << 52) - 1);
    }
    let scaled = if exp & 1 == 0 {
        (1 << 8) | ((fraction >> 44) & 0xff)
    } else {
        (1 << 7) | ((fraction >> 45) & 0x7f)
    };
    let rexp = match n {
        16 => (44 - exp).div_euclid(2),
        32 => (380 - exp).div_euclid(2),
        _ => (3068 - exp).div_euclid(2),
    };
    let est = rsqrt_estimate(scaled);
    ((rexp as u64) & ((1 << e) - 1)) << fb | ((est & 0xff) << 44) >> (52 - fb)
}
fn frecpx(f: Format, a: u64, fl: &mut u32) -> u64 {
    let (e, fb) = fbits(f);
    let n = e + fb + 1;
    if is_nan(f, a) {
        return soft::add(f, a, a, false, fl);
    }
    let sign = (a >> (n - 1)) & 1;
    let exp = (a >> fb) & ((1 << e) - 1);
    let new = if exp == 0 {
        ((1 << e) - 1) & !1
    } else {
        !exp & ((1 << e) - 1)
    };
    sign << (n - 1) | new << fb
}
/// FRINT32/64{Z,X}
fn frint_n(f: Format, a: u64, mode: Rounding, bits: u32, fl: &mut u32) -> u64 {
    let mut local = 0;
    let min = soft::from_int(f, 1u64 << (bits - 1), false, 64, &mut local);
    let min = soft::neg(f, min);
    if is_nan(f, a) || is_inf(f, a) {
        *fl |= soft::IOC;
        return min;
    }
    let r = soft::round_int(f, a, mode, &mut local);
    let mut l2 = 0;
    let i = soft::to_int(f, r, true, bits, Rounding::Trunc, &mut l2);
    if l2 & soft::IOC != 0 {
        *fl |= soft::IOC;
        return min;
    }
    let _ = i;
    if r != a & f.mask() {
        *fl |= soft::IXC;
    }
    r
}

/// FCVTXN: double -> single with round-to-odd.
fn fcvtxn(x: u64, fl: &mut u32) -> u64 {
    let mut local = 0;
    let r = soft::convert(F64, F32, x, &mut local);
    if is_nan(F64, x) {
        *fl |= local;
        return r;
    }
    let inexact = local & soft::IXC != 0;
    *fl |= local;
    if !inexact {
        return r;
    }
    // Round toward zero then force the lsb to 1.
    let t = soft::to_int(F64, 0, false, 32, Rounding::Trunc, &mut 0);
    let _ = t;
    let back = soft::convert(F32, F64, r, &mut 0);
    let mag = |v: u64| v & !(1 << 63);
    let rz = if mag(back) > mag(x) { r - 1 } else { r };
    rz | 1
}

fn across(st: &mut State, w: u32, fl: &mut u32) -> R<()> {
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let size = (w >> 22) & 3;
    let opc = (w >> 12) & 31;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let a = st.v[n as usize];
    if opc == 0x0c || opc == 0x0f {
        // FMAXNMV/FMINNMV/FMAXV/FMINV (S only for vectors, H via size 0)
        let (f, es) = if u { (F32, 32) } else { (F16, 16) };
        if u && (size & 1 != 0 || !q) {
            return Err(Undefined);
        }
        let lanes = elems(q, es);
        let max = size >> 1 == 0;
        let mut vals: Vec<u64> = (0..lanes).map(|i| lane(a, es, i)).collect();
        while vals.len() > 1 {
            vals = vals
                .chunks(2)
                .map(|c| {
                    if opc == 0x0c {
                        soft::min_max_num(f, c[0], c[1], max, fl)
                    } else {
                        fmax(f, c[0], c[1], max, fl)
                    }
                })
                .collect();
        }
        set_s(st, d, es, vals[0]);
        return Ok(());
    }
    let es = 8u32 << size;
    if size == 3 || (size == 2 && !q) {
        return Err(Undefined);
    }
    let lanes = elems(q, es);
    let vals: Vec<i128> = (0..lanes)
        .map(|i| {
            let x = lane(a, es, i);
            if u {
                i128::from(x)
            } else {
                i128::from(sx(x, es))
            }
        })
        .collect();
    let (r, out_es) = match opc {
        3 => (vals.iter().sum::<i128>() as u64, 2 * es),
        0x0a => (*vals.iter().max().unwrap() as u64, es),
        0x1a => (*vals.iter().min().unwrap() as u64, es),
        0x1b if !u => (vals.iter().sum::<i128>() as u64, es),
        _ => return Err(Undefined),
    };
    set_s(st, d, out_es, r);
    Ok(())
}

fn by_element(st: &mut State, w: u32, scalar: bool, fl: &mut u32, qc: &mut bool) -> R<()> {
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let size = (w >> 22) & 3;
    let l = (w >> 21) & 1;
    let mbit = (w >> 20) & 1;
    let rm4 = (w >> 16) & 15;
    let opc = (w >> 12) & 15;
    let h = (w >> 11) & 1;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let fp = matches!((opc, u), (1, false) | (5, false) | (9, _));
    let (es, index, m) = if fp {
        match size {
            0 => (16, h << 2 | l << 1 | mbit, rm4),
            2 => (32, h << 1 | l, mbit << 4 | rm4),
            3 => {
                if l != 0 {
                    return Err(Undefined);
                }
                (64, h, mbit << 4 | rm4)
            }
            _ => return Err(Undefined),
        }
    } else {
        match size {
            1 => (16, h << 2 | l << 1 | mbit, rm4),
            2 => (32, h << 1 | l, mbit << 4 | rm4),
            _ => return Err(Undefined),
        }
    };
    let (a, b, old) = (st.v[n as usize], st.v[m as usize], st.v[d as usize]);
    let y = lane(b, es, index);
    if fp {
        let f = fmt(es);
        let lanes = if scalar { 1 } else { elems(q, es) };
        if es == 64 && !q && !scalar {
            return Err(Undefined);
        }
        let mut r = 0u128;
        for i in 0..lanes {
            let x = lane(a, es, i);
            let acc = lane(old, es, i);
            let out = match (opc, u) {
                (1, false) => soft::mul_add(f, acc, x, y, fl),
                (5, false) => soft::mul_add(f, acc, soft::neg(f, x), y, fl),
                (9, false) => soft::mul(f, x, y, fl),
                (9, true) => fmulx(f, x, y, fl),
                _ => return Err(Undefined),
            };
            put(&mut r, es, i, out);
        }
        if scalar {
            st.v[d as usize] = r & u128::from(mask(es));
        } else {
            finish(st, d, r, q);
        }
        return Ok(());
    }
    let long = matches!(opc, 2 | 3 | 6 | 7 | 10 | 11);
    if long {
        let part = u32::from(q && !scalar);
        let nl = if scalar { 1 } else { 64 / es };
        let wide = 2 * es;
        let ext = |v: u64| -> i128 {
            if u {
                i128::from(v)
            } else {
                i128::from(sx(v, es))
            }
        };
        let yy = ext(y);
        let mut r = 0u128;
        for i in 0..nl {
            let x = ext(lane(a, es, i + part * nl));
            let acc = lane(old, wide, i);
            let am = mask(wide);
            let out = match opc {
                2 => acc.wrapping_add((x * yy) as u64) & am,
                6 => acc.wrapping_sub((x * yy) as u64) & am,
                10 => (x * yy) as u64 & am,
                3 | 7 | 11 if !u => {
                    let p = sat_s(2 * x * yy, wide, qc);
                    match opc {
                        3 => sat_s(
                            i128::from(sx(acc, wide)) + i128::from(sx(p, wide)),
                            wide,
                            qc,
                        ),
                        7 => sat_s(
                            i128::from(sx(acc, wide)) - i128::from(sx(p, wide)),
                            wide,
                            qc,
                        ),
                        _ => p,
                    }
                }
                _ => return Err(Undefined),
            };
            put(&mut r, wide, i, out);
        }
        st.v[d as usize] = if scalar {
            r & u128::from(mask(wide))
        } else {
            r
        };
        return Ok(());
    }
    if opc == 14 && size == 2 {
        // SDOT/UDOT by element (4 bytes of the indexed 32-bit lane)
        let lanes = elems(q, 32);
        let mut r = 0u128;
        for i in 0..lanes {
            let mut acc = lane(old, 32, i);
            for k in 0..4 {
                let x = lane(a, 8, 4 * i + k);
                let yy = (y >> (8 * k)) & 0xff;
                let p = if u {
                    x * yy
                } else {
                    (sx(x, 8) * sx(yy, 8)) as u64
                };
                acc = acc.wrapping_add(p);
            }
            put(&mut r, 32, i, acc);
        }
        finish(st, d, r, q);
        return Ok(());
    }
    let lanes = if scalar { 1 } else { elems(q, es) };
    let mut r = 0u128;
    for i in 0..lanes {
        let x = lane(a, es, i);
        let acc = lane(old, es, i);
        let all = mask(es);
        let out = match (opc, u) {
            (0, true) => acc.wrapping_add(x.wrapping_mul(y)) & all,
            (4, true) => acc.wrapping_sub(x.wrapping_mul(y)) & all,
            (8, false) => x.wrapping_mul(y) & all,
            (13, true) | (15, true) => {
                let p = 2 * i128::from(sx(x, es)) * i128::from(sx(y, es));
                let p = if opc == 15 { -p } else { p };
                let acc2 = i128::from(sx(acc, es)) << es;
                sat_s((acc2 + p + (1i128 << (es - 1))) >> es, es, qc)
            }
            (12, false) | (13, false) => {
                let p = 2 * i128::from(sx(x, es)) * i128::from(sx(y, es));
                let p = if opc == 13 {
                    p + (1i128 << (es - 1))
                } else {
                    p
                };
                sat_s(p >> es, es, qc)
            }
            _ => return Err(Undefined),
        };
        put(&mut r, es, i, out);
    }
    if scalar {
        st.v[d as usize] = r & u128::from(mask(es));
    } else {
        finish(st, d, r, q);
    }
    Ok(())
}

/// SQRDMLAH / SQRDMLSH (vector or scalar).
fn rdml(st: &mut State, w: u32, scalar: bool, qc: &mut bool) -> R<()> {
    let q = w & (1 << 30) != 0 || scalar;
    let size = (w >> 22) & 3;
    if size == 0 || size == 3 {
        return Err(Undefined);
    }
    let es = 8u32 << size;
    let sub = w & (1 << 11) != 0;
    let (d, n, m) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
    let (a, b, old) = (st.v[n as usize], st.v[m as usize], st.v[d as usize]);
    let lanes = if scalar { 1 } else { elems(q, es) };
    let mut r = 0u128;
    for i in 0..lanes {
        let p = 2 * i128::from(sx(lane(a, es, i), es)) * i128::from(sx(lane(b, es, i), es));
        let p = if sub { -p } else { p };
        let acc = i128::from(sx(lane(old, es, i), es)) << es;
        put(
            &mut r,
            es,
            i,
            sat_s((acc + p + (1i128 << (es - 1))) >> es, es, qc),
        );
    }
    if scalar {
        st.v[d as usize] = r & u128::from(mask(es));
    } else {
        finish(st, d, r, q);
    }
    Ok(())
}

fn dot(st: &mut State, w: u32) -> R<()> {
    // SDOT/UDOT (vector): 0 Q U 01110 10 0 Rm 1001 01 Rn Rd
    if (w >> 22) & 3 != 2 || w & 0x9f20_fc00 != 0x0e00_9400 {
        return Err(Undefined);
    }
    let q = w & (1 << 30) != 0;
    let u = w & (1 << 29) != 0;
    let d = w & 31;
    let n = (w >> 5) & 31;
    let m = (w >> 16) & 31;
    let (a, b, old) = (st.v[n as usize], st.v[m as usize], st.v[d as usize]);
    let mut r = 0u128;
    for i in 0..elems(q, 32) {
        let mut acc = lane(old, 32, i);
        for k in 0..4 {
            let x = lane(a, 8, 4 * i + k);
            let y = lane(b, 8, 4 * i + k);
            acc = acc.wrapping_add(if u {
                x * y
            } else {
                (sx(x, 8) * sx(y, 8)) as u64
            });
        }
        put(&mut r, 32, i, acc);
    }
    finish(st, d, r, q);
    Ok(())
}

// ------------------------------------------------------------------
// AdvSIMD scalar
// ------------------------------------------------------------------
fn scalar_simd(st: &mut State, w: u32, fl: &mut u32, qc: &mut bool) -> R<()> {
    if w & 0xdfe0_8400 == 0x5e00_0400 {
        // DUP (element), scalar: MOV Vd, Vn.T[i]
        let imm5 = (w >> 16) & 31;
        let size = imm5.trailing_zeros();
        if size > 3 {
            return Err(Undefined);
        }
        let es = 8 << size;
        let idx = imm5 >> (size + 1);
        let x = lane(st.v[((w >> 5) & 31) as usize], es, idx);
        set_s(st, w & 31, es, x);
        return Ok(());
    }
    if w & 0xdf80_0400 == 0x5f00_0400 && (w >> 19) & 15 != 0 {
        return shift_imm(st, w, true, fl, qc);
    }
    if w & 0xdf00_0400 == 0x5f00_0000 {
        return by_element(st, w, true, fl, qc);
    }
    if w & 0xdf3e_0c00 == 0x5e30_0800 {
        // pairwise scalar: ADDP (D), FADDP/FMAXNMP/FMINNMP/FMAXP/FMINP
        let u = w & (1 << 29) != 0;
        let size = (w >> 22) & 3;
        let opc = (w >> 12) & 31;
        let a = st.v[((w >> 5) & 31) as usize];
        let d = w & 31;
        if !u {
            if opc == 0x1b && size == 3 {
                let r = lane(a, 64, 0).wrapping_add(lane(a, 64, 1));
                set_s(st, d, 64, r);
                return Ok(());
            }
            // FP16 pairwise (U=0): FADDP etc on two halves
            let (f, es) = (F16, 16);
            let (x, y) = (lane(a, es, 0), lane(a, es, 1));
            let r = pairwise_fp(f, opc, size >> 1, x, y, fl)?;
            set_s(st, d, es, r);
            return Ok(());
        }
        let (f, es) = if size & 1 == 1 { (F64, 64) } else { (F32, 32) };
        let (x, y) = (lane(a, es, 0), lane(a, es, 1));
        let r = pairwise_fp(f, opc, size >> 1, x, y, fl)?;
        set_s(st, d, es, r);
        return Ok(());
    }
    if w & 0xff20_f400 == 0x7e00_8400 {
        return rdml(st, w, true, qc);
    }
    if w & 0xdf20_0400 == 0x5e20_0400 {
        return three_same(st, w | (1 << 30), true, fl, qc);
    }
    if w & 0xdf7e_0c00 == 0x5e78_0800 {
        return two_misc_h(st, w, true, true, fl, qc);
    }
    if w & 0xdf3e_0c00 == 0x5e20_0800 {
        return two_misc(st, w, true, fl, qc);
    }
    if w & 0xdf20_0c00 == 0x5e20_0000 {
        // scalar three-different: SQDMLAL/SQDMLSL/SQDMULL
        return Err(Undefined);
    }
    if w & 0xff00_8c00 == 0x5e00_0000
        || w & 0xff20_8c00 == 0x5e00_0800
        || w & 0xff3e_0c00 == 0x5e28_0800
    {
        return sha(st, w);
    }
    Err(Undefined)
}

fn pairwise_fp(f: Format, opc: u32, hi: u32, x: u64, y: u64, fl: &mut u32) -> R<u64> {
    Ok(match (opc, hi) {
        (0x0c, 0) => soft::min_max_num(f, x, y, true, fl),
        (0x0c, 1) => soft::min_max_num(f, x, y, false, fl),
        (0x0d, 0) => soft::add(f, x, y, false, fl),
        (0x0f, 0) => fmax(f, x, y, true, fl),
        (0x0f, 1) => fmax(f, x, y, false, fl),
        _ => return Err(Undefined),
    })
}

// ------------------------------------------------------------------
// Crypto
// ------------------------------------------------------------------
const SBOX: [u8; 256] = {
    let mut s = [0u8; 256];
    let mut p: u8 = 1;
    let mut q: u8 = 1;
    loop {
        p = p ^ (p << 1) ^ if p & 0x80 != 0 { 0x1b } else { 0 };
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        s[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    s[0] = 0x63;
    s
};
const INV_SBOX: [u8; 256] = {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    inv
};
fn xtime(b: u8) -> u8 {
    (b << 1) ^ if b & 0x80 != 0 { 0x1b } else { 0 }
}
fn gmul(a: u8, b: u8) -> u8 {
    let (mut a, mut b, mut r) = (a, b, 0u8);
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    r
}

fn aes(st: &mut State, w: u32) -> R<()> {
    let d = (w & 31) as usize;
    let n = ((w >> 5) & 31) as usize;
    let opc = (w >> 12) & 31;
    let mut s = st.v[d].to_le_bytes();
    let k = st.v[n].to_le_bytes();
    match opc {
        4 | 5 => {
            // AESE / AESD: AddRoundKey, ShiftRows, SubBytes (or inverses)
            for i in 0..16 {
                s[i] ^= k[i];
            }
            let mut t = [0u8; 16];
            for c in 0..4 {
                for r in 0..4 {
                    let src = if opc == 4 {
                        (c + r) % 4
                    } else {
                        (c + 4 - r) % 4
                    };
                    t[c * 4 + r] = s[src * 4 + r];
                }
            }
            for i in 0..16 {
                t[i] = if opc == 4 {
                    SBOX[t[i] as usize]
                } else {
                    INV_SBOX[t[i] as usize]
                };
            }
            st.v[d] = u128::from_le_bytes(t);
        }
        6 | 7 => {
            // AESMC / AESIMC
            let s = k;
            let mut t = [0u8; 16];
            for c in 0..4 {
                let col = &s[c * 4..c * 4 + 4];
                for r in 0..4 {
                    t[c * 4 + r] = if opc == 6 {
                        gmul(col[r], 2)
                            ^ gmul(col[(r + 1) % 4], 3)
                            ^ col[(r + 2) % 4]
                            ^ col[(r + 3) % 4]
                    } else {
                        gmul(col[r], 14)
                            ^ gmul(col[(r + 1) % 4], 11)
                            ^ gmul(col[(r + 2) % 4], 13)
                            ^ gmul(col[(r + 3) % 4], 9)
                    };
                }
            }
            st.v[d] = u128::from_le_bytes(t);
        }
        _ => return Err(Undefined),
    }
    Ok(())
}

fn w32(v: u128, i: u32) -> u32 {
    (v >> (32 * i)) as u32
}
fn from32(e: [u32; 4]) -> u128 {
    e.iter()
        .enumerate()
        .fold(0u128, |a, (i, &x)| a | (u128::from(x) << (32 * i)))
}

/// SHA-1 and SHA-256 (FEAT_SHA1, FEAT_SHA256), per the Arm pseudocode.
fn sha(st: &mut State, w: u32) -> R<()> {
    let d = (w & 31) as usize;
    let n = ((w >> 5) & 31) as usize;
    let m = ((w >> 16) & 31) as usize;
    if w & 0xff20_8c00 == 0x5e00_0000 {
        let (op1, op2, op3) = (st.v[d], st.v[n], st.v[m]);
        let r = match (w >> 12) & 7 {
            o @ 0..=2 => {
                // SHA1C / SHA1P / SHA1M: X = Qd, Y = Sn, W = Vm
                let mut x = [w32(op1, 0), w32(op1, 1), w32(op1, 2), w32(op1, 3)];
                let mut y = w32(op2, 0);
                for e in 0..4 {
                    let (b, c, dd) = (x[1], x[2], x[3]);
                    let t = match o {
                        0 => (b & c) | (!b & dd),
                        1 => b ^ c ^ dd,
                        _ => (b & c) | (b & dd) | (c & dd),
                    };
                    y = y
                        .wrapping_add(x[0].rotate_left(5))
                        .wrapping_add(t)
                        .wrapping_add(w32(op3, e));
                    x[1] = x[1].rotate_left(30);
                    // ROL(Y:X, 32)
                    let top = x[3];
                    x = [y, x[0], x[1], x[2]];
                    y = top;
                }
                from32(x)
            }
            3 => {
                // SHA1SU0
                let t = (op2 << 64) | (op1 >> 64);
                t ^ op1 ^ op3
            }
            4 | 5 => {
                // SHA256H / SHA256H2
                let part1 = (w >> 12) & 7 == 4;
                let (xs, ys) = if part1 { (op1, op2) } else { (op2, op1) };
                let mut x = [w32(xs, 0), w32(xs, 1), w32(xs, 2), w32(xs, 3)];
                let mut y = [w32(ys, 0), w32(ys, 1), w32(ys, 2), w32(ys, 3)];
                for e in 0..4 {
                    let chs = (y[0] & y[1]) | (!y[0] & y[2]);
                    let maj = (x[0] & x[1]) | (x[0] & x[2]) | (x[1] & x[2]);
                    let s1 = y[0].rotate_right(6) ^ y[0].rotate_right(11) ^ y[0].rotate_right(25);
                    let s0 = x[0].rotate_right(2) ^ x[0].rotate_right(13) ^ x[0].rotate_right(22);
                    let t1 = y[3]
                        .wrapping_add(s1)
                        .wrapping_add(chs)
                        .wrapping_add(w32(op3, e));
                    x[3] = t1.wrapping_add(x[3]);
                    y[3] = t1.wrapping_add(s0).wrapping_add(maj);
                    // ROL(Y:X, 32)
                    let (xt, yt) = (x[3], y[3]);
                    x = [yt, x[0], x[1], x[2]];
                    y = [xt, y[0], y[1], y[2]];
                }
                if part1 { from32(x) } else { from32(y) }
            }
            6 => {
                // SHA256SU1
                let t0 = (op3 << 96) | (op2 >> 32);
                let mut r = [0u32; 4];
                let sig = |x: u32| x.rotate_right(17) ^ x.rotate_right(19) ^ (x >> 10);
                for (e, slot) in r.iter_mut().enumerate().take(2) {
                    *slot = sig(w32(op3, 2 + e as u32))
                        .wrapping_add(w32(op1, e as u32))
                        .wrapping_add(w32(t0, e as u32));
                }
                for e in 2..4 {
                    r[e] = sig(r[e - 2])
                        .wrapping_add(w32(op1, e as u32))
                        .wrapping_add(w32(t0, e as u32));
                }
                from32(r)
            }
            _ => return Err(Undefined),
        };
        st.v[d] = r;
        return Ok(());
    }
    if w & 0xff3e_0c00 == 0x5e28_0800 {
        let (op1, op2) = (st.v[d], st.v[n]);
        let r = match (w >> 12) & 31 {
            0 => u128::from(w32(op2, 0).rotate_left(30)), // SHA1H
            1 => {
                // SHA1SU1
                let t = op1 ^ (op2 >> 32);
                let mut r = [0u32; 4];
                for (e, slot) in r.iter_mut().enumerate() {
                    *slot = w32(t, e as u32).rotate_left(1);
                }
                r[3] ^= w32(t, 0).rotate_left(2);
                from32(r)
            }
            2 => {
                // SHA256SU0
                let t = (op2 << 96) | (op1 >> 32);
                let mut r = [0u32; 4];
                for (e, slot) in r.iter_mut().enumerate() {
                    let x = w32(t, e as u32);
                    *slot = (x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3))
                        .wrapping_add(w32(op1, e as u32));
                }
                from32(r)
            }
            _ => return Err(Undefined),
        };
        st.v[d] = r;
        return Ok(());
    }
    Err(Undefined)
}

/// FEAT_SHA3 and FEAT_SHA512.
fn sha3(st: &mut State, w: u32) -> R<()> {
    let d = (w & 31) as usize;
    let n = ((w >> 5) & 31) as usize;
    let m = ((w >> 16) & 31) as usize;
    let a = ((w >> 10) & 31) as usize;
    let lo = |v: u128| v as u64;
    let hi = |v: u128| (v >> 64) as u64;
    let pack = |h: u64, l: u64| (u128::from(h) << 64) | u128::from(l);
    if w & 0xffe0_8000 == 0xce00_0000 {
        st.v[d] = st.v[n] ^ st.v[m] ^ st.v[a]; // EOR3
        return Ok(());
    }
    if w & 0xffe0_8000 == 0xce20_0000 {
        st.v[d] = st.v[n] ^ (st.v[m] & !st.v[a]); // BCAX
        return Ok(());
    }
    if w & 0xffe0_0000 == 0xce80_0000 {
        // XAR: (Vn ^ Vm) ROR imm6 per 64-bit lane
        let r = (w >> 10) & 63;
        let x = st.v[n] ^ st.v[m];
        st.v[d] = pack(hi(x).rotate_right(r), lo(x).rotate_right(r));
        return Ok(());
    }
    if w & 0xffff_fc00 == 0xcec0_8000 {
        // SHA512SU0
        let (wv, x) = (st.v[d], st.v[n]);
        let sig = |v: u64| v.rotate_right(1) ^ v.rotate_right(8) ^ (v >> 7);
        st.v[d] = pack(
            hi(wv).wrapping_add(sig(lo(x))),
            lo(wv).wrapping_add(sig(hi(wv))),
        );
        return Ok(());
    }
    if w & 0xffe0_f000 == 0xce60_8000 {
        let (x, y, wv) = (st.v[n], st.v[m], st.v[d]);
        let r = match (w >> 10) & 3 {
            0 => {
                // SHA512H
                let s1 = |v: u64| v.rotate_right(14) ^ v.rotate_right(18) ^ v.rotate_right(41);
                let h = ((hi(y) & lo(x)) ^ (!hi(y) & hi(x)))
                    .wrapping_add(s1(hi(y)))
                    .wrapping_add(hi(wv));
                let tmp = h.wrapping_add(lo(y));
                let l = ((tmp & hi(y)) ^ (!tmp & lo(x)))
                    .wrapping_add(s1(tmp))
                    .wrapping_add(lo(wv));
                pack(h, l)
            }
            1 => {
                // SHA512H2
                let s0 = |v: u64| v.rotate_right(28) ^ v.rotate_right(34) ^ v.rotate_right(39);
                let h = ((lo(x) & hi(y)) ^ (lo(x) & lo(y)) ^ (hi(y) & lo(y)))
                    .wrapping_add(s0(lo(y)))
                    .wrapping_add(hi(wv));
                let l = ((h & lo(y)) ^ (h & hi(y)) ^ (hi(y) & lo(y)))
                    .wrapping_add(s0(h))
                    .wrapping_add(lo(wv));
                pack(h, l)
            }
            2 => {
                // SHA512SU1
                let sig = |v: u64| v.rotate_right(19) ^ v.rotate_right(61) ^ (v >> 6);
                pack(
                    hi(wv).wrapping_add(sig(hi(x))).wrapping_add(hi(y)),
                    lo(wv).wrapping_add(sig(lo(x))).wrapping_add(lo(y)),
                )
            }
            _ => {
                // RAX1
                let (p, q) = (st.v[n], st.v[m]);
                pack(hi(p) ^ hi(q).rotate_left(1), lo(p) ^ lo(q).rotate_left(1))
            }
        };
        st.v[d] = r;
        return Ok(());
    }
    Err(Undefined)
}

// ------------------------------------------------------------------
// Structure loads/stores (LD1-LD4, ST1-ST4, LD1R-LD4R, single lanes)
// ------------------------------------------------------------------
pub(crate) fn structure(st: &mut State, w: u32) -> R<()> {
    let q = w & (1 << 30) != 0;
    let l = w & (1 << 22) != 0;
    let post = w & (1 << 23) != 0;
    let rm = (w >> 16) & 31;
    let rn = (w >> 5) & 31;
    let t = w & 31;
    let size = (w >> 10) & 3;
    let opcode = (w >> 12) & 15;
    let base = xsp(st, rn);
    let mut addr = base;
    let datasize = if q { 16 } else { 8 };
    if w & (1 << 24) == 0 {
        // multiple structures
        if w & (1 << 21) != 0 {
            return Err(Undefined);
        }
        let (regs, selem) = match opcode {
            0 => (4, 4),
            2 => (4, 1),
            4 => (3, 3),
            6 => (3, 1),
            7 => (1, 1),
            8 => (2, 2),
            10 => (2, 1),
            _ => return Err(Undefined),
        };
        let es = 8u32 << size;
        if size == 3 && !q && selem != 1 {
            return Err(Undefined);
        }
        let ebytes = u64::from(es / 8);
        let lanes = datasize * 8 / es;
        if selem == 1 {
            for r in 0..regs {
                let reg = ((t + r) % 32) as usize;
                if l {
                    let v = if q {
                        super::interp::load128(st, addr)
                    } else {
                        u128::from(load(st, addr, 3))
                    };
                    st.v[reg] = v;
                } else if q {
                    store128(st, addr, st.v[reg]);
                } else {
                    store(st, addr, 3, st.v[reg] as u64);
                }
                addr += datasize as u64;
            }
        } else {
            let mut vals: Vec<u128> = (0..selem)
                .map(|r| if l { 0 } else { st.v[((t + r) % 32) as usize] })
                .collect();
            for e in 0..lanes {
                for (r, v) in vals.iter_mut().enumerate() {
                    if l {
                        let x = load(st, addr, size);
                        put(v, es, e, x);
                    } else {
                        store(st, addr, size, lane(*v, es, e));
                    }
                    let _ = r;
                    addr += ebytes;
                }
            }
            if l {
                for (r, v) in vals.into_iter().enumerate() {
                    st.v[((t + r as u32) % 32) as usize] =
                        if q { v } else { v & u128::from(u64::MAX) };
                }
            }
        }
    } else {
        // single structure
        let r_bit = (w >> 21) & 1;
        let s = (w >> 12) & 1;
        let scale = opcode >> 2;
        let selem = (((opcode >> 1) & 1) << 1 | r_bit) + 1;
        let (es, index) = match scale {
            0 => (8u32, (u32::from(q) << 3) | (s << 2) | size),
            1 => {
                if size & 1 != 0 {
                    return Err(Undefined);
                }
                (16, (u32::from(q) << 2) | (s << 1) | (size >> 1))
            }
            2 => {
                if size & 2 != 0 {
                    return Err(Undefined);
                }
                if size & 1 == 0 {
                    (32, (u32::from(q) << 1) | s)
                } else {
                    if s != 0 {
                        return Err(Undefined);
                    }
                    (64, u32::from(q))
                }
            }
            _ => {
                // replicate
                if !l || s != 0 {
                    return Err(Undefined);
                }
                (8 << size, 0)
            }
        };
        let lg = es.trailing_zeros() - 3;
        for r in 0..selem {
            let reg = ((t + r) % 32) as usize;
            if scale == 3 {
                let x = load(st, addr, lg);
                let mut v = 0u128;
                for i in 0..datasize * 8 / es {
                    put(&mut v, es, i, x);
                }
                st.v[reg] = v;
            } else if l {
                let x = load(st, addr, lg);
                let mut v = st.v[reg];
                put(&mut v, es, index, x);
                st.v[reg] = v;
            } else {
                store(st, addr, lg, lane(st.v[reg], es, index));
            }
            addr += u64::from(es / 8);
        }
    }
    if post {
        let nb = if rm == 31 {
            addr
        } else {
            base.wrapping_add(xr(st, rm))
        };
        super::interp::setxsp(st, rn, nb, true);
    }
    let _ = load128;
    Ok(())
}
