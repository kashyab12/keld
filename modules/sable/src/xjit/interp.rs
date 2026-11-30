//! Reference A64 interpreter over [`State`] and flat guest memory. The
//! translator calls [`xjit_helper`] for instructions it doesn't translate
//! natively; [`exec`] alone is a complete (slow) portable engine. Semantics
//! follow the Arm ARM pseudocode; FP/SIMD is in [`super::simd`].
use super::State;

/// What an instruction did to control flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Next,
    Branch(u64),
    Svc(u16),
    Brk(u16),
    Halt,
}

/// The instruction can't run: undefined or unsupported here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Undefined;

pub type R<T> = Result<T, Undefined>;

/// Exit code for the translator (see `runtime::reason`).
const UNDEF_REASON: u32 = 6;

/// Called by translated code: run one non-branch instruction.
///
/// # Safety
/// `st` must point to a live State whose guest memory is mapped at mem_base.
pub unsafe extern "C" fn xjit_helper(st: *mut State, word: u32, pc: u64) -> u32 {
    // SAFETY: translated code passes its own state pointer.
    let st = unsafe { &mut *st };
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        super::mxcsr_fold(st);
        if super::HELPER_STATS.load(std::sync::atomic::Ordering::Relaxed) {
            let mut m = super::HELPER_COUNTS.lock().unwrap();
            *m.get_or_insert_with(Default::default)
                .entry(word & !0x3ff)
                .or_insert(0) += 1;
        }
    }
    crate::fp::soft::set_rmode(((st.fpcr >> 22) & 3) as u32);
    let r = exec(st, word, pc);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    super::mxcsr_enter(st);
    match r {
        Ok(Flow::Next) => 0,
        _ => {
            st.pc = pc;
            st.exit_info = u64::from(word);
            UNDEF_REASON
        }
    }
}

// ---------- registers ----------
#[inline]
pub(crate) fn xr(st: &State, r: u32) -> u64 {
    if r == 31 { 0 } else { st.x[r as usize] }
}
#[inline]
pub(crate) fn xsp(st: &State, r: u32) -> u64 {
    if r == 31 { st.sp } else { st.x[r as usize] }
}
#[inline]
pub(crate) fn setx(st: &mut State, r: u32, v: u64, sf: bool) {
    if r != 31 {
        st.x[r as usize] = if sf { v } else { v as u32 as u64 };
    }
}
#[inline]
pub(crate) fn setxsp(st: &mut State, r: u32, v: u64, sf: bool) {
    let v = if sf { v } else { v as u32 as u64 };
    if r == 31 {
        st.sp = v;
    } else {
        st.x[r as usize] = v;
    }
}

// ---------- memory ----------
#[inline]
/// Host pointer for a guest data address. The top byte is ignored (TBI), as
/// Linux and Darwin configure EL0 on arm64.
pub(crate) fn host(st: &State, addr: u64) -> *mut u8 {
    st.mem_base.wrapping_add(addr & 0x00ff_ffff_ffff_ffff) as *mut u8
}
pub(crate) fn load(st: &State, addr: u64, size: u32) -> u64 {
    let p = host(st, addr);
    // SAFETY: guest memory is mapped at mem_base; a bad address faults like the
    // native access would.
    unsafe {
        match size {
            0 => u64::from(p.read()),
            1 => u64::from((p as *const u16).read_unaligned()),
            2 => u64::from((p as *const u32).read_unaligned()),
            _ => (p as *const u64).read_unaligned(),
        }
    }
}
pub(crate) fn store(st: &State, addr: u64, size: u32, v: u64) {
    let p = host(st, addr);
    // SAFETY: as in load().
    unsafe {
        match size {
            0 => p.write(v as u8),
            1 => (p as *mut u16).write_unaligned(v as u16),
            2 => (p as *mut u32).write_unaligned(v as u32),
            _ => (p as *mut u64).write_unaligned(v),
        }
    }
}
pub(crate) fn load128(st: &State, addr: u64) -> u128 {
    // SAFETY: as in load().
    unsafe { (host(st, addr) as *const u128).read_unaligned() }
}
pub(crate) fn store128(st: &State, addr: u64, v: u128) {
    // SAFETY: as in load().
    unsafe { (host(st, addr) as *mut u128).write_unaligned(v) }
}

pub(crate) fn sext(v: u64, bits: u32) -> u64 {
    (((v << (64 - bits)) as i64) >> (64 - bits)) as u64
}

pub(crate) fn condition(nzcv: u64, cond: u32) -> bool {
    let n = nzcv >> 31 & 1 != 0;
    let z = nzcv >> 30 & 1 != 0;
    let c = nzcv >> 29 & 1 != 0;
    let v = nzcv >> 28 & 1 != 0;
    let r = match cond >> 1 {
        0 => z,
        1 => c,
        2 => n,
        3 => v,
        4 => c && !z,
        5 => n == v,
        6 => n == v && !z,
        _ => true,
    };
    if cond & 1 != 0 && cond != 15 { !r } else { r }
}

/// AddWithCarry: (result, nzcv).
pub(crate) fn add_with_carry(x: u64, y: u64, carry: bool, sf: bool) -> (u64, u64) {
    if sf {
        let (r1, c1) = x.overflowing_add(y);
        let (r, c2) = r1.overflowing_add(u64::from(carry));
        let v = ((x ^ r) & (y ^ r)) >> 63 != 0;
        let n = r >> 63;
        let z = u64::from(r == 0);
        (
            r,
            n << 31 | z << 30 | u64::from(c1 || c2) << 29 | u64::from(v) << 28,
        )
    } else {
        let (x, y) = (x as u32, y as u32);
        let (r1, c1) = x.overflowing_add(y);
        let (r, c2) = r1.overflowing_add(u32::from(carry));
        let v = ((x ^ r) & (y ^ r)) >> 31 != 0;
        let n = u64::from(r >> 31);
        let z = u64::from(r == 0);
        (
            u64::from(r),
            n << 31 | z << 30 | u64::from(c1 || c2) << 29 | u64::from(v) << 28,
        )
    }
}

fn nz(r: u64, sf: bool) -> u64 {
    let (n, z) = if sf {
        (r >> 63, r == 0)
    } else {
        ((r >> 31) & 1, r as u32 == 0)
    };
    n << 31 | u64::from(z) << 30
}

pub(crate) fn shift(v: u64, kind: u32, amount: u32, sf: bool) -> u64 {
    let width = if sf { 64 } else { 32 };
    let amount = amount % width;
    let v = if sf { v } else { v as u32 as u64 };
    let r = match kind {
        0 => v << amount,
        1 => v >> amount,
        2 => {
            if sf {
                ((v as i64) >> amount) as u64
            } else {
                ((v as u32 as i32) >> amount) as u32 as u64
            }
        }
        _ => {
            if amount == 0 {
                v
            } else if sf {
                v.rotate_right(amount)
            } else {
                u64::from((v as u32).rotate_right(amount))
            }
        }
    };
    if sf { r } else { r as u32 as u64 }
}

pub(crate) fn extend(v: u64, option: u32, amount: u32) -> u64 {
    let e = match option {
        0 => v & 0xff,
        1 => v & 0xffff,
        2 => v & 0xffff_ffff,
        3 => v,
        4 => sext(v & 0xff, 8),
        5 => sext(v & 0xffff, 16),
        6 => sext(v & 0xffff_ffff, 32),
        _ => v,
    };
    e << amount
}

/// Execute one instruction at `pc`. Does not advance `st.pc`.
pub fn exec(st: &mut State, w: u32, pc: u64) -> R<Flow> {
    let op0 = (w >> 25) & 0xf;
    match op0 {
        0b1000 | 0b1001 => dp_imm(st, w, pc).map(|_| Flow::Next),
        0b1010 | 0b1011 => branch_sys(st, w, pc),
        0b0101 | 0b1101 => dp_reg(st, w).map(|_| Flow::Next),
        0b0100 | 0b0110 | 0b1100 | 0b1110 => load_store(st, w, pc).map(|_| Flow::Next),
        0b0111 | 0b1111 => super::simd::exec(st, w).map(|_| Flow::Next),
        _ => Err(Undefined),
    }
}

fn dp_imm(st: &mut State, w: u32, pc: u64) -> R<()> {
    let sf = w >> 31 != 0;
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    match (w >> 23) & 7 {
        0 | 1 => {
            let imm = sext(u64::from(((w >> 5) & 0x7ffff) << 2 | ((w >> 29) & 3)), 21);
            let v = if sf {
                (pc & !0xfff).wrapping_add(imm << 12)
            } else {
                pc.wrapping_add(imm)
            };
            setx(st, rd, v, true);
        }
        2 => {
            let sub = w & (1 << 30) != 0;
            let s = w & (1 << 29) != 0;
            let imm = u64::from((w >> 10) & 0xfff) << if w & (1 << 22) != 0 { 12 } else { 0 };
            let a = xsp(st, rn);
            let (r, flags) = if sub {
                add_with_carry(a, !imm, true, sf)
            } else {
                add_with_carry(a, imm, false, sf)
            };
            if s {
                st.set_nzcv(flags);
                setx(st, rd, r, sf);
            } else {
                setxsp(st, rd, r, sf);
            }
        }
        4 => {
            let opc = (w >> 29) & 3;
            let imm = super_bit_mask(w, sf)?;
            let a = xr(st, rn);
            let r = match opc {
                0 | 3 => a & imm,
                1 => a | imm,
                _ => a ^ imm,
            };
            let r = if sf { r } else { r as u32 as u64 };
            if opc == 3 {
                st.set_nzcv(nz(r, sf));
                setx(st, rd, r, sf);
            } else {
                setxsp(st, rd, r, sf);
            }
        }
        5 => {
            let opc = (w >> 29) & 3;
            let hw = (w >> 21) & 3;
            if !sf && hw >= 2 {
                return Err(Undefined);
            }
            let imm = u64::from((w >> 5) & 0xffff) << (hw * 16);
            match opc {
                0 => setx(st, rd, !imm, sf),
                2 => setx(st, rd, imm, sf),
                3 => {
                    let old = xr(st, rd);
                    setx(st, rd, (old & !(0xffff << (hw * 16))) | imm, sf);
                }
                _ => return Err(Undefined),
            }
        }
        6 => {
            let opc = (w >> 29) & 3;
            let n = (w >> 22) & 1;
            let immr = (w >> 16) & 63;
            let imms = (w >> 10) & 63;
            if opc == 3 || (n != 0) != sf || (!sf && (immr >= 32 || imms >= 32)) {
                return Err(Undefined);
            }
            let width = if sf { 64 } else { 32 };
            let src = xr(st, rn);
            let ones = |k: u32| if k >= 64 { u64::MAX } else { (1u64 << k) - 1 };
            // Arm pseudocode DecodeBitMasks(immediate=FALSE) via rotate form.
            let (wmask, tmask) = {
                let welem = ones(imms + 1);
                let r = immr;
                let wm = if r == 0 {
                    welem
                } else {
                    (welem >> r) | (welem << (width - r))
                } & ones(width);
                let d = imms.wrapping_sub(immr) & (width - 1);
                (wm, ones(d + 1))
            };
            let rot = if immr == 0 {
                src & ones(width)
            } else if sf {
                src.rotate_right(immr)
            } else {
                u64::from((src as u32).rotate_right(immr))
            };
            let dst = if opc == 1 { xr(st, rd) } else { 0 };
            let bot = (dst & !wmask) | (rot & wmask);
            let top = match opc {
                0 => {
                    if (src >> imms) & 1 != 0 {
                        ones(width)
                    } else {
                        0
                    }
                }
                1 => dst,
                _ => 0,
            };
            let r = (top & !tmask) | (bot & tmask);
            setx(st, rd, r, sf);
        }
        7 => {
            let n = (w >> 22) & 1;
            let rm = (w >> 16) & 31;
            let lsb = (w >> 10) & 63;
            if (w >> 29) & 3 != 0 || (n != 0) != sf || (w >> 21) & 1 != 0 || (!sf && lsb >= 32) {
                return Err(Undefined);
            }
            let hi = xr(st, rn);
            let lo = xr(st, rm);
            let r = if lsb == 0 {
                lo
            } else if sf {
                (lo >> lsb) | (hi << (64 - lsb))
            } else {
                u64::from((lo as u32 >> lsb) | ((hi as u32) << (32 - lsb)))
            };
            setx(st, rd, r, sf);
        }
        _ => return Err(Undefined),
    }
    Ok(())
}

/// DecodeBitMasks for logical immediates; None if reserved.
pub(crate) fn bit_mask(n: u32, imms: u32, immr: u32, wide: bool) -> Option<u64> {
    let selector = (n << 6) | (!imms & 63);
    if selector == 0 {
        return None;
    }
    let len = 31 - selector.leading_zeros();
    if len < 1 || (!wide && n != 0) {
        return None;
    }
    let width = 1u32 << len;
    let ones = (imms & (width - 1)) + 1;
    if ones == width {
        return None;
    }
    let rotate = immr & (width - 1);
    let bits = (1u64 << ones) - 1;
    let mask = if width == 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    };
    let element = if rotate == 0 {
        bits
    } else {
        ((bits >> rotate) | (bits << (width - rotate))) & mask
    };
    let mut value = 0u64;
    let total = if wide { 64 } else { 32 };
    let mut shift = 0;
    while shift < total {
        value |= element << shift;
        shift += width;
    }
    Some(value)
}

fn super_bit_mask(w: u32, sf: bool) -> R<u64> {
    let n = (w >> 22) & 1;
    let imms = (w >> 10) & 63;
    let immr = (w >> 16) & 63;
    bit_mask(n, imms, immr, sf).ok_or(Undefined)
}

fn dp_reg(st: &mut State, w: u32) -> R<()> {
    let sf = w >> 31 != 0;
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let rm = (w >> 16) & 31;
    if w & 0x1f00_0000 == 0x0a00_0000 {
        let opc = (w >> 29) & 3;
        let amount = (w >> 10) & 63;
        if !sf && amount >= 32 {
            return Err(Undefined);
        }
        let mut b = shift(xr(st, rm), (w >> 22) & 3, amount, sf);
        if w & (1 << 21) != 0 {
            b = !b;
        }
        let a = xr(st, rn);
        let r = match opc {
            0 | 3 => a & b,
            1 => a | b,
            _ => a ^ b,
        };
        let r = if sf { r } else { r as u32 as u64 };
        if opc == 3 {
            st.set_nzcv(nz(r, sf));
        }
        setx(st, rd, r, sf);
        return Ok(());
    }
    if w & 0x1f20_0000 == 0x0b00_0000 {
        let sub = w & (1 << 30) != 0;
        let s = w & (1 << 29) != 0;
        let kind = (w >> 22) & 3;
        let amount = (w >> 10) & 63;
        if kind == 3 || (!sf && amount >= 32) {
            return Err(Undefined);
        }
        let b = shift(xr(st, rm), kind, amount, sf);
        let a = xr(st, rn);
        let (r, flags) = if sub {
            add_with_carry(a, !b, true, sf)
        } else {
            add_with_carry(a, b, false, sf)
        };
        if s {
            st.set_nzcv(flags);
        }
        setx(st, rd, r, sf);
        return Ok(());
    }
    if w & 0x1f20_0000 == 0x0b20_0000 {
        let sub = w & (1 << 30) != 0;
        let s = w & (1 << 29) != 0;
        let amount = (w >> 10) & 7;
        if (w >> 22) & 3 != 0 || amount > 4 {
            return Err(Undefined);
        }
        let b = extend(xr(st, rm), (w >> 13) & 7, amount);
        let a = xsp(st, rn);
        let (r, flags) = if sub {
            add_with_carry(a, !b, true, sf)
        } else {
            add_with_carry(a, b, false, sf)
        };
        if s {
            st.set_nzcv(flags);
            setx(st, rd, r, sf);
        } else {
            setxsp(st, rd, r, sf);
        }
        return Ok(());
    }
    if w & 0x1fe0_0000 == 0x1a00_0000 {
        let sub = w & (1 << 30) != 0;
        let s = w & (1 << 29) != 0;
        let op2 = (w >> 10) & 63;
        if op2 != 0 {
            return flagm(st, w);
        }
        let c = st.nzcv() >> 29 & 1 != 0;
        let b = xr(st, rm);
        let (r, flags) = add_with_carry(xr(st, rn), if sub { !b } else { b }, c, sf);
        if s {
            st.set_nzcv(flags);
        }
        setx(st, rd, r, sf);
        return Ok(());
    }
    if w & 0x1fe0_0000 == 0x1a40_0000 {
        if w & (1 << 29) == 0 || w & (1 << 10) != 0 || w & (1 << 4) != 0 {
            return Err(Undefined);
        }
        let sub = w & (1 << 30) != 0;
        let cond = (w >> 12) & 15;
        let nzcv = st.nzcv();
        if condition(nzcv, cond) {
            let a = xr(st, rn);
            let b = if w & (1 << 11) != 0 {
                u64::from(rm)
            } else {
                xr(st, rm)
            };
            let (_, flags) = if sub {
                add_with_carry(a, !b, true, sf)
            } else {
                add_with_carry(a, b, false, sf)
            };
            st.set_nzcv(flags);
        } else {
            st.set_nzcv(u64::from(w & 15) << 28);
        }
        return Ok(());
    }
    if w & 0x1fe0_0000 == 0x1a80_0000 {
        if w & (1 << 29) != 0 || w & (1 << 11) != 0 {
            return Err(Undefined);
        }
        let cond = (w >> 12) & 15;
        let r = if condition(st.nzcv(), cond) {
            xr(st, rn)
        } else {
            let b = xr(st, rm);
            match ((w >> 30) & 1) << 1 | ((w >> 10) & 1) {
                0 => b,
                1 => b.wrapping_add(1),
                2 => !b,
                _ => b.wrapping_neg(),
            }
        };
        setx(st, rd, r, sf);
        return Ok(());
    }
    if w & 0x5fe0_0000 == 0x1ac0_0000 {
        return dp2(st, w);
    }
    if w & 0x5fe0_0000 == 0x5ac0_0000 {
        return dp1(st, w);
    }
    if w & 0x1f00_0000 == 0x1b00_0000 {
        let ra = (w >> 10) & 31;
        let o0 = w & (1 << 15) != 0;
        let op31 = (w >> 21) & 7;
        if (w >> 29) & 3 != 0 {
            return Err(Undefined);
        }
        let a = xr(st, rn);
        let b = xr(st, rm);
        let acc = xr(st, ra);
        let r = match (op31, sf) {
            (0, _) => {
                let p = a.wrapping_mul(b);
                if o0 {
                    acc.wrapping_sub(p)
                } else {
                    acc.wrapping_add(p)
                }
            }
            (1, true) | (5, true) => {
                let p = if op31 == 1 {
                    (a as u32 as i32 as i64).wrapping_mul(b as u32 as i32 as i64) as u64
                } else {
                    (a as u32 as u64).wrapping_mul(b as u32 as u64)
                };
                if o0 {
                    acc.wrapping_sub(p)
                } else {
                    acc.wrapping_add(p)
                }
            }
            (2, true) if !o0 => ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64,
            (6, true) if !o0 => ((u128::from(a) * u128::from(b)) >> 64) as u64,
            _ => return Err(Undefined),
        };
        setx(st, rd, r, sf);
        return Ok(());
    }
    Err(Undefined)
}

/// RMIF, SETF8, SETF16 (FEAT_FlagM).
fn flagm(st: &mut State, w: u32) -> R<()> {
    if w & 0xffe0_7c10 == 0xba00_0400 {
        // RMIF Xn, #shift, #mask
        let shift_amt = (w >> 15) & 63;
        let mask = u64::from(w & 15);
        let tmp = xr(st, (w >> 5) & 31).rotate_right(shift_amt);
        let nzcv = st.nzcv() >> 28;
        let new = (nzcv & !mask) | (tmp & mask);
        st.set_nzcv(new << 28);
        return Ok(());
    }
    if w & 0xffff_bc1f == 0x3a00_080d {
        let sz16 = w & (1 << 14) != 0;
        let v = xr(st, (w >> 5) & 31);
        let bits = if sz16 { 16 } else { 8 };
        let n = (v >> (bits - 1)) & 1;
        let z = u64::from(v & ((1 << bits) - 1) == 0);
        let vv = ((v >> bits) ^ (v >> (bits - 1))) & 1;
        let c = st.nzcv() >> 29 & 1;
        st.set_nzcv(n << 31 | z << 30 | c << 29 | vv << 28);
        return Ok(());
    }
    Err(Undefined)
}

fn crc32(mut acc: u32, data: u64, bytes: u32, poly: u32) -> u32 {
    for i in 0..bytes {
        acc ^= ((data >> (i * 8)) & 0xff) as u32;
        for _ in 0..8 {
            acc = if acc & 1 != 0 {
                (acc >> 1) ^ poly
            } else {
                acc >> 1
            };
        }
    }
    acc
}

fn dp2(st: &mut State, w: u32) -> R<()> {
    let sf = w >> 31 != 0;
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let rm = (w >> 16) & 31;
    let opcode = (w >> 10) & 63;
    if w & (1 << 29) != 0 {
        return Err(Undefined);
    }
    let a = xr(st, rn);
    let b = xr(st, rm);
    let r = match opcode {
        2 => {
            if sf {
                a.checked_div(b).unwrap_or(0)
            } else {
                u64::from((a as u32).checked_div(b as u32).unwrap_or(0))
            }
        }
        3 => {
            if sf {
                if b == 0 {
                    0
                } else {
                    (a as i64).wrapping_div(b as i64) as u64
                }
            } else if b as u32 == 0 {
                0
            } else {
                (a as u32 as i32).wrapping_div(b as u32 as i32) as u32 as u64
            }
        }
        8..=11 => shift(a, opcode - 8, (b % if sf { 64 } else { 32 }) as u32, sf),
        12 => return Err(Undefined), // PACGA
        16..=23 => {
            // CRC32{B,H,W,X} (C bit 12)
            let size = opcode & 3;
            let castagnoli = opcode & 4 != 0;
            if (size == 3) != sf {
                return Err(Undefined);
            }
            let poly = if castagnoli { 0x82f6_3b78 } else { 0xedb8_8320 };
            u64::from(crc32(a as u32, b, 1 << size, poly))
        }
        _ => {
            // SMAX/SMIN/UMAX/UMIN (FEAT_CSSC, register)
            if opcode & 0x3c == 0x18 {
                let o = opcode & 3;
                return cssc_minmax(st, rd, a, b, o, sf);
            }
            return Err(Undefined);
        }
    };
    setx(st, rd, r, sf);
    Ok(())
}

fn cssc_minmax(st: &mut State, rd: u32, a: u64, b: u64, o: u32, sf: bool) -> R<()> {
    let (sa, sb) = if sf {
        (a as i64, b as i64)
    } else {
        (i64::from(a as u32 as i32), i64::from(b as u32 as i32))
    };
    let (ua, ub) = if sf {
        (a, b)
    } else {
        (a & 0xffff_ffff, b & 0xffff_ffff)
    };
    let r = match o {
        0 => sa.max(sb) as u64,
        1 => ua.max(ub),
        2 => sa.min(sb) as u64,
        _ => ua.min(ub),
    };
    setx(st, rd, r, sf);
    Ok(())
}

fn dp1(st: &mut State, w: u32) -> R<()> {
    let sf = w >> 31 != 0;
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let opcode = (w >> 10) & 63;
    let opcode2 = (w >> 16) & 31;
    if w & (1 << 29) != 0 {
        return Err(Undefined);
    }
    if opcode2 == 1 {
        // PAC/AUT/XPAC: without pointer authentication, pointers carry no
        // signature; AUT* returns the pointer and XPAC* is identity.
        return Ok(());
    }
    if opcode2 != 0 {
        return Err(Undefined);
    }
    let a = xr(st, rn);
    let r = match (opcode, sf) {
        (0, true) => a.reverse_bits(),
        (0, false) => u64::from((a as u32).reverse_bits()),
        (1, _) => {
            let m = 0x00ff_00ff_00ff_00ffu64;
            ((a >> 8) & m) | ((a & m) << 8)
        }
        (2, false) => u64::from((a as u32).swap_bytes()),
        (2, true) => {
            let lo = (a as u32).swap_bytes() as u64;
            let hi = ((a >> 32) as u32).swap_bytes() as u64;
            hi << 32 | lo
        }
        (3, true) => a.swap_bytes(),
        (4, true) => u64::from(a.leading_zeros()),
        (4, false) => u64::from((a as u32).leading_zeros()),
        (5, true) => u64::from(((a ^ (a << 1)) | 1).leading_zeros()),
        (5, false) => u64::from((((a as u32) ^ ((a as u32) << 1)) | 1).leading_zeros()),
        (6, true) => u64::from(a.trailing_zeros()),
        (6, false) => u64::from((a as u32).trailing_zeros()),
        (7, true) => u64::from(a.count_ones()),
        (7, false) => u64::from((a as u32).count_ones()),
        (8, true) => (a as i64).unsigned_abs(),
        (8, false) => u64::from((a as u32 as i32).unsigned_abs()),
        _ => return Err(Undefined),
    };
    setx(st, rd, r, sf);
    Ok(())
}

// ---------- system ----------
/// The guest's generic timer frequency (Apple silicon's 24 MHz).
pub const CNTFRQ: u64 = 24_000_000;

/// CNTVCT_EL0: CLOCK_MONOTONIC in CNTFRQ ticks.
pub fn counter() -> u64 {
    let mut ts = [0i64; 2];
    // SAFETY: clock_gettime into a local timespec.
    unsafe { clock_gettime(1, ts.as_mut_ptr()) };
    let ns = ts[0] as u128 * 1_000_000_000 + ts[1] as u128;
    (ns * u128::from(CNTFRQ) / 1_000_000_000) as u64
}

unsafe extern "C" {
    fn clock_gettime(clock: i32, ts: *mut i64) -> i32;
}

fn branch_sys(st: &mut State, w: u32, pc: u64) -> R<Flow> {
    let offset = |bits: u32, at: u32| sext(u64::from((w >> at) & ((1 << bits) - 1)), bits) << 2;
    if w & 0x7c00_0000 == 0x1400_0000 {
        if w >> 31 != 0 {
            st.x[30] = pc + 4;
        }
        return Ok(Flow::Branch(pc.wrapping_add(offset(26, 0))));
    }
    if w & 0x7e00_0000 == 0x3400_0000 {
        let sf = w >> 31 != 0;
        let v = xr(st, w & 31);
        let zero = if sf { v == 0 } else { v as u32 == 0 };
        let take = zero != (w & (1 << 24) != 0);
        return Ok(if take {
            Flow::Branch(pc.wrapping_add(offset(19, 5)))
        } else {
            Flow::Next
        });
    }
    if w & 0x7e00_0000 == 0x3600_0000 {
        let bit = ((w >> 31) << 5) | ((w >> 19) & 31);
        let set = (xr(st, w & 31) >> bit) & 1 != 0;
        let take = set == (w & (1 << 24) != 0);
        return Ok(if take {
            Flow::Branch(pc.wrapping_add(offset(14, 5)))
        } else {
            Flow::Next
        });
    }
    if w & 0xff00_0000 == 0x5400_0000 {
        return Ok(if condition(st.nzcv(), w & 15) {
            Flow::Branch(pc.wrapping_add(offset(19, 5)))
        } else {
            Flow::Next
        });
    }
    if w & 0xff00_0000 == 0xd400_0000 {
        let imm = ((w >> 5) & 0xffff) as u16;
        return Ok(match ((w >> 21) & 7, w & 31) {
            (0, 1) => Flow::Svc(imm),
            (1, 0) => Flow::Brk(imm),
            _ => Flow::Halt,
        });
    }
    if w & 0xfe00_0000 == 0xd600_0000 {
        let opc = (w >> 21) & 15;
        if (w >> 16) & 31 != 31 {
            return Err(Undefined);
        }
        let target = xr(st, (w >> 5) & 31);
        match opc {
            0 | 2 | 8 => {}
            1 | 9 => st.x[30] = pc + 4,
            _ => return Err(Undefined),
        }
        return Ok(Flow::Branch(target));
    }
    system(st, w).map(|_| Flow::Next)
}

fn system(st: &mut State, w: u32) -> R<()> {
    if w & 0xffff_f01f == 0xd503_201f {
        return Ok(()); // hints
    }
    if w & 0xffff_f0ff == 0xd503_305f {
        st.excl_size = 0;
        return Ok(());
    }
    if w & 0xffff_f09f == 0xd503_309f {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        return Ok(()); // DSB, DMB, ISB, SB
    }
    if w == 0xd500_401f {
        let n = st.nzcv() ^ (1 << 29);
        st.set_nzcv(n);
        return Ok(());
    }
    if w == 0xd500_403f || w == 0xd500_405f {
        // XAFLAG / AXFLAG
        let n = st.nzcv() >> 28;
        let (nn, z, c, v) = ((n >> 3) & 1, (n >> 2) & 1, (n >> 1) & 1, n & 1);
        let r = if w == 0xd500_405f {
            // AXFLAG
            let z2 = z | v;
            let c2 = c & !v & 1;
            z2 << 2 | c2 << 1
        } else {
            let n2 = !c & !z & 1;
            let z2 = z & c;
            let c2 = c | z;
            let v2 = !c & z & 1;
            n2 << 3 | z2 << 2 | c2 << 1 | v2
        };
        let _ = nn;
        st.set_nzcv(r << 28);
        return Ok(());
    }
    if w & 0xfff8_f01f == 0xd500_401f {
        return Ok(()); // MSR (immediate) to PSTATE fields: no effect in user mode here
    }
    let rt = w & 31;
    if w & 0xffff_ffe0 == 0xd50b_7420 {
        // DC ZVA: zero the 64-byte block.
        let addr = xr(st, rt) & !63;
        for i in 0..8 {
            store(st, addr + i * 8, 3, 0);
        }
        return Ok(());
    }
    if w & 0xfff8_0000 == 0xd508_0000 {
        return Ok(()); // other SYS (cache maintenance): no effect
    }
    if w & 0xfff0_0000 == 0xd530_0000 {
        let reg = (w >> 5) & 0x7fff;
        let v = match reg {
            0x5a10 => st.nzcv(),                            // NZCV
            0x5a20 => st.fpcr,                              // FPCR
            0x5a21 => st.fpsr,                              // FPSR
            0x5e82 => st.tpidr,                             // TPIDR_EL0
            0x5e83 => st.tpidrro,                           // TPIDRRO_EL0
            0x5f00 => CNTFRQ,                               // CNTFRQ_EL0
            0x5f01 | 0x5f02 | 0x5f05 | 0x5f06 => counter(), // CNT[PV]CT(SS)
            0x5807 => 4,                                    // DCZID_EL0: 64-byte DC ZVA
            0x5801 => 0x8444_c004,                          // CTR_EL0
            0x4000 => 0x610f_0000,                          // MIDR_EL1
            0x5a15 => 0,                                    // DIT
            0x5a16 => 0,                                    // SSBS
            0x5a17 => 0,                                    // TCO
            _ => return Err(Undefined),
        };
        setx(st, rt, v, true);
        return Ok(());
    }
    if w & 0xfff0_0000 == 0xd510_0000 {
        let reg = (w >> 5) & 0x7fff;
        let v = xr(st, rt);
        match reg {
            0x5a10 => st.set_nzcv(v & 0xf000_0000),
            0x5a20 => st.fpcr = v & 0x07ff_9f00,
            0x5a21 => {
                st.fpsr = v & 0xf800_009f;
                // MXCSR holds flags native FP code raised since the last
                // clear; they were folded into the old FPSR and must go.
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                super::mxcsr_clear_flags();
            }
            0x5e82 => st.tpidr = v,
            0x5a15..=0x5a17 => {}
            _ => return Err(Undefined),
        }
        return Ok(());
    }
    Err(Undefined)
}

// ---------- loads and stores ----------
fn load_store(st: &mut State, w: u32, pc: u64) -> R<()> {
    if w & 0x3f00_0000 == 0x0800_0000 {
        return exclusive(st, w);
    }
    if w & 0x3b00_0000 == 0x1800_0000 {
        let opc = w >> 30;
        let rt = w & 31;
        let addr = pc.wrapping_add(sext(u64::from((w >> 5) & 0x7ffff), 19) << 2);
        if w & (1 << 26) != 0 {
            return match opc {
                0 => super::simd::set_v(st, rt, load(st, addr, 2) as u128),
                1 => super::simd::set_v(st, rt, load(st, addr, 3) as u128),
                2 => super::simd::set_v(st, rt, load128(st, addr)),
                _ => Err(Undefined),
            };
        }
        match opc {
            0 => setx(st, rt, load(st, addr, 2), true),
            1 => setx(st, rt, load(st, addr, 3), true),
            2 => setx(st, rt, sext(load(st, addr, 2), 32), true),
            _ => {}
        }
        return Ok(());
    }
    if w & 0x3a00_0000 == 0x2800_0000 {
        return pair(st, w);
    }
    if w & 0x3f20_0c00 == 0x1900_0000 && w & (1 << 26) == 0 {
        let size = w >> 30;
        let opc = (w >> 22) & 3;
        let rt = w & 31;
        let addr = xsp(st, (w >> 5) & 31).wrapping_add(sext(u64::from((w >> 12) & 511), 9));
        match opc {
            0 => {
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
                store(st, addr, size, xr(st, rt));
                std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            }
            1 => setx(st, rt, load(st, addr, size), true),
            2 if size < 3 => setx(st, rt, sext(load(st, addr, size), 8 << size), true),
            3 if size < 2 => setx(st, rt, sext(load(st, addr, size), 8 << size), false),
            _ => return Err(Undefined),
        }
        return Ok(());
    }
    if w & 0x3b00_0000 == 0x3800_0000 || w & 0x3b00_0000 == 0x3900_0000 {
        return single(st, w);
    }
    if w & 0xbf00_0000 == 0x0c00_0000 || w & 0xbf00_0000 == 0x0d00_0000 {
        return super::simd::structure(st, w);
    }
    Err(Undefined)
}

fn single(st: &mut State, w: u32) -> R<()> {
    let size = w >> 30;
    let v = w & (1 << 26) != 0;
    let opc = (w >> 22) & 3;
    let rt = w & 31;
    let rn = (w >> 5) & 31;
    let (addr, writeback) = if w & (1 << 24) != 0 {
        let log = if v && opc >= 2 { 4 } else { size };
        (
            xsp(st, rn).wrapping_add(u64::from((w >> 10) & 0xfff) << log),
            None,
        )
    } else if w & (1 << 21) == 0 {
        let off = sext(u64::from((w >> 12) & 511), 9);
        let base = xsp(st, rn);
        match (w >> 10) & 3 {
            0 | 2 => (base.wrapping_add(off), None),
            1 => (base, Some(base.wrapping_add(off))),
            _ => (base.wrapping_add(off), Some(base.wrapping_add(off))),
        }
    } else {
        match (w >> 10) & 3 {
            2 => {
                let option = (w >> 13) & 7;
                if option & 2 == 0 {
                    return Err(Undefined);
                }
                let log = if v && opc >= 2 { 4 } else { size };
                let amount = if w & (1 << 12) != 0 { log } else { 0 };
                (
                    xsp(st, rn).wrapping_add(extend(xr(st, (w >> 16) & 31), option, amount)),
                    None,
                )
            }
            0 if !v => return atomic(st, w),
            _ if !v && size == 3 && w & (1 << 10) != 0 => {
                let imm = sext(u64::from(((w >> 22) & 1) << 9 | ((w >> 12) & 511)), 10) << 3;
                let a = xsp(st, rn).wrapping_add(imm);
                let val = load(st, a, 3);
                if w & (1 << 11) != 0 {
                    setxsp(st, rn, a, true);
                }
                setx(st, rt, val, true);
                return Ok(());
            }
            _ => return Err(Undefined),
        }
    };
    if v {
        let q = opc >= 2;
        if q && size != 0 {
            return Err(Undefined);
        }
        if opc & 1 == 1 {
            let val = if q {
                load128(st, addr)
            } else {
                u128::from(load(st, addr, size))
            };
            super::simd::set_v(st, rt, val)?;
        } else if q {
            store128(st, addr, st.v[rt as usize]);
        } else {
            store(st, addr, size, st.v[rt as usize] as u64);
        }
    } else {
        match (size, opc) {
            (_, 0) => store(st, addr, size, xr(st, rt)),
            (_, 1) => {
                let val = load(st, addr, size);
                setx(st, rt, val, true);
            }
            (3, 2) => {} // PRFM
            (2, 3) | (3, 3) => return Err(Undefined),
            (_, 2) => {
                let val = sext(load(st, addr, size), 8 << size);
                setx(st, rt, val, true);
            }
            (_, _) => {
                let val = sext(load(st, addr, size), 8 << size);
                setx(st, rt, val, false);
            }
        }
    }
    if let Some(nb) = writeback {
        setxsp(st, rn, nb, true);
    }
    Ok(())
}

fn pair(st: &mut State, w: u32) -> R<()> {
    let opc = w >> 30;
    let v = w & (1 << 26) != 0;
    let mode = (w >> 23) & 3;
    let l = w & (1 << 22) != 0;
    let rt = w & 31;
    let rt2 = (w >> 10) & 31;
    let rn = (w >> 5) & 31;
    let (log, signed) = if v {
        match opc {
            0 => (2, false),
            1 => (3, false),
            2 => (4, false),
            _ => return Err(Undefined),
        }
    } else {
        match (opc, l) {
            (0, _) => (2, false),
            (1, true) => (2, true),
            (2, _) => (3, false),
            _ => return Err(Undefined),
        }
    };
    let off = (sext(u64::from((w >> 15) & 127), 7) as i64 * (1i64 << log)) as u64;
    let base = xsp(st, rn);
    let (addr, wb) = match mode {
        1 => (base, Some(base.wrapping_add(off))),
        3 => (base.wrapping_add(off), Some(base.wrapping_add(off))),
        _ => (base.wrapping_add(off), None),
    };
    let a2 = addr.wrapping_add(1 << log);
    if v {
        let rd = |st: &State, a| {
            if log == 4 {
                load128(st, a)
            } else {
                u128::from(load(st, a, log))
            }
        };
        if l {
            let (x, y) = (rd(st, addr), rd(st, a2));
            super::simd::set_v(st, rt, x)?;
            super::simd::set_v(st, rt2, y)?;
        } else if log == 4 {
            store128(st, addr, st.v[rt as usize]);
            store128(st, a2, st.v[rt2 as usize]);
        } else {
            store(st, addr, log, st.v[rt as usize] as u64);
            store(st, a2, log, st.v[rt2 as usize] as u64);
        }
    } else if l {
        let (mut x, mut y) = (load(st, addr, log), load(st, a2, log));
        if signed {
            x = sext(x, 32);
            y = sext(y, 32);
        }
        setx(st, rt, x, true);
        setx(st, rt2, y, true);
    } else {
        store(st, addr, log, xr(st, rt));
        store(st, a2, log, xr(st, rt2));
    }
    if let Some(nb) = wb {
        setxsp(st, rn, nb, true);
    }
    Ok(())
}

use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::SeqCst};

/// Atomic compare-exchange of `size` bytes at `addr`; returns the old value.
fn cas(st: &State, addr: u64, size: u32, expected: u64, new: u64) -> R<u64> {
    let p = host(st, addr);
    if (p as usize) & ((1 << size) - 1) != 0 {
        return Err(Undefined);
    }
    // SAFETY: aligned pointer into mapped guest memory.
    unsafe {
        Ok(match size {
            0 => match AtomicU8::from_ptr(p).compare_exchange(
                expected as u8,
                new as u8,
                SeqCst,
                SeqCst,
            ) {
                Ok(v) | Err(v) => u64::from(v),
            },
            1 => match AtomicU16::from_ptr(p.cast()).compare_exchange(
                expected as u16,
                new as u16,
                SeqCst,
                SeqCst,
            ) {
                Ok(v) | Err(v) => u64::from(v),
            },
            2 => match AtomicU32::from_ptr(p.cast()).compare_exchange(
                expected as u32,
                new as u32,
                SeqCst,
                SeqCst,
            ) {
                Ok(v) | Err(v) => u64::from(v),
            },
            _ => {
                match AtomicU64::from_ptr(p.cast()).compare_exchange(expected, new, SeqCst, SeqCst)
                {
                    Ok(v) | Err(v) => v,
                }
            }
        })
    }
}

fn cas128(st: &State, addr: u64, expected: u128, new: u128) -> R<u128> {
    let p = host(st, addr);
    if (p as usize) & 15 != 0 {
        return Err(Undefined);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap();
        // SAFETY: aligned guest location; serialised by LOCK (portable fallback).
        unsafe {
            let q = p as *mut u128;
            let old = q.read_volatile();
            if old == expected {
                q.write_volatile(new);
            }
            Ok(old)
        }
    }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: aligned 16-byte guest location; LOCK CMPXCHG16B.
    unsafe {
        let (mut lo, mut hi) = (expected as u64, (expected >> 64) as u64);
        std::arch::asm!(
            "xchg rbx, {nlo}",
            "lock cmpxchg16b [{p}]",
            "xchg rbx, {nlo}",
            p = in(reg) p,
            nlo = inout(reg) new as u64 => _,
            inout("rax") lo,
            inout("rdx") hi,
            in("rcx") (new >> 64) as u64,
        );
        Ok(u128::from(hi) << 64 | u128::from(lo))
    }
}

fn exclusive(st: &mut State, w: u32) -> R<()> {
    let size = w >> 30;
    let o2 = w & (1 << 23) != 0;
    let l = w & (1 << 22) != 0;
    let o1 = w & (1 << 21) != 0;
    let rs = (w >> 16) & 31;
    let rt2 = (w >> 10) & 31;
    let rn = (w >> 5) & 31;
    let rt = w & 31;
    let addr = xsp(st, rn);
    match (o2, o1) {
        (true, false) => {
            if l {
                let v = load(st, addr, size);
                setx(st, rt, v, true);
            } else {
                std::sync::atomic::fence(SeqCst);
                store(st, addr, size, xr(st, rt));
                std::sync::atomic::fence(SeqCst);
            }
        }
        (true, true) => {
            if rt2 != 31 {
                return Err(Undefined);
            }
            let mask = if size == 3 {
                u64::MAX
            } else {
                (1 << (8 << size)) - 1
            };
            let old = cas(st, addr, size, xr(st, rs) & mask, xr(st, rt))?;
            setx(st, rs, old, size == 3);
        }
        (false, true) if size < 2 => {
            // CASP
            if rt2 != 31 || rs & 1 != 0 || rt & 1 != 0 {
                return Err(Undefined);
            }
            if size == 0 {
                let exp = (xr(st, rs) & 0xffff_ffff) | xr(st, rs + 1) << 32;
                let new = (xr(st, rt) & 0xffff_ffff) | xr(st, rt + 1) << 32;
                let old = cas(st, addr, 3, exp, new)?;
                setx(st, rs, old, false);
                setx(st, rs + 1, old >> 32, false);
            } else {
                let exp = u128::from(xr(st, rs)) | u128::from(xr(st, rs + 1)) << 64;
                let new = u128::from(xr(st, rt)) | u128::from(xr(st, rt + 1)) << 64;
                let old = cas128(st, addr, exp, new)?;
                setx(st, rs, old as u64, true);
                setx(st, rs + 1, (old >> 64) as u64, true);
            }
        }
        (false, pair) => {
            let wide = size == 3;
            if l {
                if pair {
                    if size < 2 {
                        return Err(Undefined);
                    }
                    if size == 2 {
                        let v = load(st, addr, 3);
                        st.excl_val = [v, 0];
                        st.excl_size = 8;
                        setx(st, rt, v, false);
                        setx(st, rt2, v >> 32, false);
                    } else {
                        let v = load128(st, addr);
                        st.excl_val = [v as u64, (v >> 64) as u64];
                        st.excl_size = 16;
                        setx(st, rt, v as u64, true);
                        setx(st, rt2, (v >> 64) as u64, true);
                    }
                } else {
                    let v = load(st, addr, size);
                    st.excl_val = [v, 0];
                    st.excl_size = 1 << size;
                    setx(st, rt, v, wide);
                }
                st.excl_addr = addr;
            } else {
                let bytes = if pair {
                    4u64 << (size - 2) << 1
                } else {
                    1 << size
                };
                let ok = st.excl_size == bytes && st.excl_addr == addr && {
                    if pair && size == 3 {
                        let exp = u128::from(st.excl_val[0]) | u128::from(st.excl_val[1]) << 64;
                        let new = u128::from(xr(st, rt)) | u128::from(xr(st, rt2)) << 64;
                        cas128(st, addr, exp, new)? == exp
                    } else if pair {
                        let new = (xr(st, rt) & 0xffff_ffff) | xr(st, rt2) << 32;
                        cas(st, addr, 3, st.excl_val[0], new)? == st.excl_val[0]
                    } else {
                        cas(st, addr, size, st.excl_val[0], xr(st, rt))? == st.excl_val[0]
                    }
                };
                st.excl_size = 0;
                setx(st, rs, u64::from(!ok), false);
            }
        }
    }
    Ok(())
}

fn atomic(st: &mut State, w: u32) -> R<()> {
    let size = w >> 30;
    let rs = (w >> 16) & 31;
    let o3 = w & (1 << 15) != 0;
    let opc = (w >> 12) & 7;
    let rn = (w >> 5) & 31;
    let rt = w & 31;
    let addr = xsp(st, rn);
    let bits = 8u32 << size;
    let mask = if size == 3 { u64::MAX } else { (1 << bits) - 1 };
    if o3 {
        match opc {
            0 => {
                let new = xr(st, rs) & mask;
                let mut old = load(st, addr, size);
                loop {
                    let seen = cas(st, addr, size, old, new)?;
                    if seen == old {
                        break;
                    }
                    old = seen;
                }
                setx(st, rt, old, size == 3);
            }
            4 if rs == 31 => {
                let v = load(st, addr, size);
                setx(st, rt, v, true);
            }
            _ => return Err(Undefined),
        }
        return Ok(());
    }
    let b = xr(st, rs) & mask;
    let mut old = load(st, addr, size);
    loop {
        let sx = |v: u64| sext(v, bits) as i64;
        let new = match opc {
            0 => old.wrapping_add(b),
            1 => old & !b,
            2 => old ^ b,
            3 => old | b,
            4 => {
                if sx(old) >= sx(b) {
                    old
                } else {
                    b
                }
            }
            5 => {
                if sx(old) <= sx(b) {
                    old
                } else {
                    b
                }
            }
            6 => old.max(b),
            _ => old.min(b),
        } & mask;
        let seen = cas(st, addr, size, old, new)?;
        if seen == old {
            break;
        }
        old = seen;
    }
    setx(st, rt, old, size == 3);
    Ok(())
}
