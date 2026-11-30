//! A small x86-64 encoder for the translator: integer ALU, moves, shifts,
//! multiply/divide, bit operations, conditional moves and jumps, and the
//! SSE/SSE4.1 forms the FP/SIMD translation uses. Registers are host
//! register numbers (0 = RAX ... 15 = R15, XMM0-15 likewise).

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RBX: u8 = 3;
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;
pub const RSI: u8 = 6;
pub const RDI: u8 = 7;
pub const R8: u8 = 8;
pub const R9: u8 = 9;
pub const R10: u8 = 10;
pub const R11: u8 = 11;
pub const R12: u8 = 12;
pub const R13: u8 = 13;
pub const R14: u8 = 14;
pub const R15: u8 = 15;

/// x86 condition codes (the low nibble of Jcc/SETcc/CMOVcc).
pub mod cc {
    pub const O: u8 = 0x0;
    pub const NO: u8 = 0x1;
    pub const B: u8 = 0x2;
    pub const AE: u8 = 0x3;
    pub const E: u8 = 0x4;
    pub const NE: u8 = 0x5;
    pub const BE: u8 = 0x6;
    pub const A: u8 = 0x7;
    pub const S: u8 = 0x8;
    pub const NS: u8 = 0x9;
    pub const P: u8 = 0xa;
    pub const NP: u8 = 0xb;
    pub const L: u8 = 0xc;
    pub const GE: u8 = 0xd;
    pub const LE: u8 = 0xe;
    pub const G: u8 = 0xf;
}

/// `[base + index*scale + disp]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mem {
    pub base: u8,
    pub index: Option<(u8, u8)>,
    pub disp: i32,
}

impl Mem {
    pub fn base(base: u8, disp: i32) -> Self {
        Self {
            base,
            index: None,
            disp,
        }
    }
    pub fn indexed(base: u8, index: u8, scale: u8, disp: i32) -> Self {
        Self {
            base,
            index: Some((index, scale)),
            disp,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Rm {
    Reg(u8),
    Mem(Mem),
}

/// Integer ALU group-1 operations (the /digit of 0x81, and op*8 for reg forms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alu {
    Add = 0,
    Or = 1,
    Adc = 2,
    Sbb = 3,
    And = 4,
    Sub = 5,
    Xor = 6,
    Cmp = 7,
}

/// Shift group-2 operations (the /digit of 0xC1/0xD3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shift {
    Rol = 0,
    Ror = 1,
    Shl = 4,
    Shr = 5,
    Sar = 7,
}

#[derive(Default)]
pub struct Asm {
    pub code: Vec<u8>,
    /// Every offset some jump was patched to (labels), for peepholes that
    /// must not cross a join point.
    pub labels: Vec<usize>,
    /// The same offsets, for O(1) membership.
    pub label_set: std::collections::HashSet<usize>,
}

impl Asm {
    pub fn len(&self) -> usize {
        self.code.len()
    }
    pub fn is_empty(&self) -> bool {
        self.code.is_empty()
    }
    pub fn byte(&mut self, b: u8) {
        self.code.push(b);
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.code.extend_from_slice(b);
    }
    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    /// Emit prefix, REX, opcode and ModRM/SIB/disp for `reg, rm`.
    /// `byte_regs`: the operands are 8-bit registers (SPL..DIL need a REX).
    #[allow(clippy::too_many_arguments)]
    fn encode(&mut self, prefix: &[u8], w: bool, opcode: &[u8], reg: u8, rm: Rm, byte_regs: bool) {
        self.bytes(prefix);
        let (b, x) = match rm {
            Rm::Reg(r) => (r >> 3, 0),
            Rm::Mem(m) => (m.base >> 3, m.index.map_or(0, |(i, _)| i >> 3)),
        };
        let rex = 0x40 | (u8::from(w) << 3) | ((reg >> 3) << 2) | (x << 1) | b;
        let need_byte_rex = byte_regs
            && ((4..8).contains(&(reg & 15)) && reg < 8
                || matches!(rm, Rm::Reg(r) if (4..8).contains(&r)));
        if rex != 0x40 || need_byte_rex {
            self.byte(rex);
        }
        self.bytes(opcode);
        self.modrm(reg & 7, rm);
    }

    fn modrm(&mut self, reg: u8, rm: Rm) {
        match rm {
            Rm::Reg(r) => self.byte(0xc0 | (reg << 3) | (r & 7)),
            Rm::Mem(m) => {
                let base = m.base & 7;
                let (mode, disp8) = if m.disp == 0 && base != 5 {
                    (0u8, false)
                } else if i8::try_from(m.disp).is_ok() {
                    (1, true)
                } else {
                    (2, false)
                };
                match m.index {
                    None if base != 4 => {
                        self.byte((mode << 6) | (reg << 3) | base);
                    }
                    None => {
                        self.byte((mode << 6) | (reg << 3) | 4);
                        self.byte(0x24);
                    }
                    Some((index, scale)) => {
                        assert!(index != RSP, "RSP cannot be an index");
                        let s = match scale {
                            1 => 0,
                            2 => 1,
                            4 => 2,
                            8 => 3,
                            _ => panic!("bad scale"),
                        };
                        self.byte((mode << 6) | (reg << 3) | 4);
                        self.byte((s << 6) | ((index & 7) << 3) | base);
                    }
                }
                if mode == 1 {
                    let _ = disp8;
                    self.byte(m.disp as i8 as u8);
                } else if mode == 2 {
                    self.u32(m.disp as u32);
                }
            }
        }
    }

    // ---- integer moves ----
    pub fn mov_rr(&mut self, w: bool, dst: u8, src: u8) {
        self.encode(&[], w, &[0x89], src, Rm::Reg(dst), false);
    }
    pub fn mov_rm(&mut self, w: bool, dst: u8, m: Mem) {
        self.encode(&[], w, &[0x8b], dst, Rm::Mem(m), false);
    }
    pub fn mov_mr(&mut self, w: bool, m: Mem, src: u8) {
        self.encode(&[], w, &[0x89], src, Rm::Mem(m), false);
    }
    pub fn mov16_mr(&mut self, m: Mem, src: u8) {
        self.encode(&[0x66], false, &[0x89], src, Rm::Mem(m), false);
    }
    pub fn mov8_mr(&mut self, m: Mem, src: u8) {
        self.encode(&[], false, &[0x88], src, Rm::Mem(m), true);
    }
    pub fn movzx8_rm(&mut self, dst: u8, rm: Rm) {
        self.encode(&[], false, &[0x0f, 0xb6], dst, rm, true);
    }
    pub fn movzx16_rm(&mut self, dst: u8, rm: Rm) {
        self.encode(&[], false, &[0x0f, 0xb7], dst, rm, false);
    }
    pub fn movsx8_rm(&mut self, w: bool, dst: u8, rm: Rm) {
        self.encode(&[], w, &[0x0f, 0xbe], dst, rm, true);
    }
    pub fn movsx16_rm(&mut self, w: bool, dst: u8, rm: Rm) {
        self.encode(&[], w, &[0x0f, 0xbf], dst, rm, false);
    }
    pub fn movsxd_rm(&mut self, dst: u8, rm: Rm) {
        self.encode(&[], true, &[0x63], dst, rm, false);
    }
    /// MOV r, imm: the shortest form that produces the 64-bit value.
    pub fn mov_ri(&mut self, dst: u8, value: u64) {
        if value == 0 {
            self.alu_rr(Alu::Xor, false, dst, dst);
        } else if value <= u32::MAX as u64 {
            if dst >= 8 {
                self.byte(0x41);
            }
            self.byte(0xb8 | (dst & 7));
            self.u32(value as u32);
        } else if (value as i64) >= i32::MIN as i64 && (value as i64) <= i32::MAX as i64 {
            self.encode(&[], true, &[0xc7], 0, Rm::Reg(dst), false);
            self.u32(value as u32);
        } else {
            self.byte(0x48 | (dst >> 3));
            self.byte(0xb8 | (dst & 7));
            self.u64(value);
        }
    }
    /// MOV r, imm without touching flags (XOR would clobber them).
    pub fn mov_ri_keep_flags(&mut self, dst: u8, value: u64) {
        if value <= u32::MAX as u64 {
            if dst >= 8 {
                self.byte(0x41);
            }
            self.byte(0xb8 | (dst & 7));
            self.u32(value as u32);
        } else {
            self.byte(0x48 | (dst >> 3));
            self.byte(0xb8 | (dst & 7));
            self.u64(value);
        }
    }
    pub fn mov_mi32(&mut self, w: bool, m: Mem, imm: i32) {
        self.encode(&[], w, &[0xc7], 0, Rm::Mem(m), false);
        self.u32(imm as u32);
    }
    /// MOV WORD [m], imm16
    pub fn mov16_mi(&mut self, m: Mem, imm: u16) {
        self.encode(&[0x66], false, &[0xc7], 0, Rm::Mem(m), false);
        self.bytes(&imm.to_le_bytes());
    }
    pub fn lea(&mut self, w: bool, dst: u8, m: Mem) {
        self.encode(&[], w, &[0x8d], dst, Rm::Mem(m), false);
    }

    // ---- integer ALU ----
    pub fn alu_rr(&mut self, op: Alu, w: bool, dst: u8, src: u8) {
        self.encode(&[], w, &[(op as u8) * 8 + 1], src, Rm::Reg(dst), false);
    }
    /// dst op= [m]
    pub fn alu_rm(&mut self, op: Alu, w: bool, dst: u8, m: Mem) {
        self.encode(&[], w, &[(op as u8) * 8 + 3], dst, Rm::Mem(m), false);
    }
    /// [m] op= src
    pub fn alu_mr(&mut self, op: Alu, w: bool, m: Mem, src: u8) {
        self.encode(&[], w, &[(op as u8) * 8 + 1], src, Rm::Mem(m), false);
    }
    pub fn alu_ri(&mut self, op: Alu, w: bool, dst: u8, imm: i32) {
        self.alu_rmi(op, w, Rm::Reg(dst), imm);
    }
    pub fn alu_rmi(&mut self, op: Alu, w: bool, rm: Rm, imm: i32) {
        if let Ok(b) = i8::try_from(imm) {
            self.encode(&[], w, &[0x83], op as u8, rm, false);
            self.byte(b as u8);
        } else {
            self.encode(&[], w, &[0x81], op as u8, rm, false);
            self.u32(imm as u32);
        }
    }
    pub fn test_rr(&mut self, w: bool, a: u8, b: u8) {
        self.encode(&[], w, &[0x85], b, Rm::Reg(a), false);
    }
    pub fn test_ri(&mut self, w: bool, a: u8, imm: u32) {
        self.encode(&[], w, &[0xf7], 0, Rm::Reg(a), false);
        self.u32(imm);
    }
    pub fn not(&mut self, w: bool, r: u8) {
        self.encode(&[], w, &[0xf7], 2, Rm::Reg(r), false);
    }
    pub fn neg(&mut self, w: bool, r: u8) {
        self.encode(&[], w, &[0xf7], 3, Rm::Reg(r), false);
    }
    pub fn shift_ri(&mut self, op: Shift, w: bool, r: u8, amount: u8) {
        if amount == 0 {
            return;
        }
        self.encode(&[], w, &[0xc1], op as u8, Rm::Reg(r), false);
        self.byte(amount);
    }
    /// Shift by CL.
    pub fn shift_rcl(&mut self, op: Shift, w: bool, r: u8) {
        self.encode(&[], w, &[0xd3], op as u8, Rm::Reg(r), false);
    }
    pub fn shld_ri(&mut self, w: bool, dst: u8, src: u8, amount: u8) {
        self.encode(&[], w, &[0x0f, 0xa4], src, Rm::Reg(dst), false);
        self.byte(amount);
    }
    pub fn shrd_ri(&mut self, w: bool, dst: u8, src: u8, amount: u8) {
        self.encode(&[], w, &[0x0f, 0xac], src, Rm::Reg(dst), false);
        self.byte(amount);
    }
    pub fn imul_rr(&mut self, w: bool, dst: u8, src: u8) {
        self.encode(&[], w, &[0x0f, 0xaf], dst, Rm::Reg(src), false);
    }
    /// RDX:RAX = RAX * r (unsigned).
    pub fn mul_r(&mut self, w: bool, r: u8) {
        self.encode(&[], w, &[0xf7], 4, Rm::Reg(r), false);
    }
    /// RDX:RAX = RAX * r (signed).
    pub fn imul1_r(&mut self, w: bool, r: u8) {
        self.encode(&[], w, &[0xf7], 5, Rm::Reg(r), false);
    }
    pub fn div_r(&mut self, w: bool, r: u8) {
        self.encode(&[], w, &[0xf7], 6, Rm::Reg(r), false);
    }
    pub fn idiv_r(&mut self, w: bool, r: u8) {
        self.encode(&[], w, &[0xf7], 7, Rm::Reg(r), false);
    }
    pub fn cqo(&mut self, w: bool) {
        if w {
            self.byte(0x48);
        }
        self.byte(0x99);
    }
    pub fn bswap(&mut self, w: bool, r: u8) {
        self.byte(0x40 | (u8::from(w) << 3) | (r >> 3));
        self.byte(0x0f);
        self.byte(0xc8 | (r & 7));
    }
    pub fn ror16_8(&mut self, r: u8) {
        // ROL r16, 8
        self.encode(&[0x66], false, &[0xc1], 0, Rm::Reg(r), false);
        self.byte(8);
    }
    /// BSR dst, src (ZF=1 if src == 0, dst undefined).
    pub fn bsr(&mut self, w: bool, dst: u8, src: u8) {
        self.encode(&[], w, &[0x0f, 0xbd], dst, Rm::Reg(src), false);
    }
    pub fn bt_ri(&mut self, w: bool, r: u8, bit: u8) {
        self.encode(&[], w, &[0x0f, 0xba], 4, Rm::Reg(r), false);
        self.byte(bit);
    }
    pub fn setcc(&mut self, c: u8, r: u8) {
        self.encode(&[], false, &[0x0f, 0x90 | c], 0, Rm::Reg(r), true);
    }
    pub fn cmov(&mut self, c: u8, w: bool, dst: u8, src: u8) {
        self.encode(&[], w, &[0x0f, 0x40 | c], dst, Rm::Reg(src), false);
    }
    pub fn xchg_mr(&mut self, w: bool, m: Mem, r: u8) {
        self.encode(&[], w, &[0x87], r, Rm::Mem(m), false);
    }
    pub fn xchg8_mr(&mut self, m: Mem, r: u8) {
        self.encode(&[], false, &[0x86], r, Rm::Mem(m), true);
    }
    pub fn xchg16_mr(&mut self, m: Mem, r: u8) {
        self.encode(&[0x66], false, &[0x87], r, Rm::Mem(m), false);
    }
    pub fn lahf(&mut self) {
        self.byte(0x9f);
    }
    pub fn sahf(&mut self) {
        self.byte(0x9e);
    }
    pub fn cmc(&mut self) {
        self.byte(0xf5);
    }
    pub fn stc(&mut self) {
        self.byte(0xf9);
    }
    pub fn clc(&mut self) {
        self.byte(0xf8);
    }
    pub fn mfence(&mut self) {
        self.bytes(&[0x0f, 0xae, 0xf0]);
    }
    pub fn push(&mut self, r: u8) {
        if r >= 8 {
            self.byte(0x41);
        }
        self.byte(0x50 | (r & 7));
    }
    pub fn pop(&mut self, r: u8) {
        if r >= 8 {
            self.byte(0x41);
        }
        self.byte(0x58 | (r & 7));
    }
    pub fn ret(&mut self) {
        self.byte(0xc3);
    }
    pub fn call_r(&mut self, r: u8) {
        self.encode(&[], false, &[0xff], 2, Rm::Reg(r), false);
    }
    pub fn jmp_r(&mut self, r: u8) {
        self.encode(&[], false, &[0xff], 4, Rm::Reg(r), false);
    }
    pub fn jmp_m(&mut self, m: Mem) {
        self.encode(&[], false, &[0xff], 4, Rm::Mem(m), false);
    }
    /// JMP rel32; returns the offset of the rel32 field.
    pub fn jmp32(&mut self) -> usize {
        self.byte(0xe9);
        let at = self.len();
        self.u32(0);
        at
    }
    /// Jcc rel32; returns the offset of the rel32 field.
    pub fn jcc32(&mut self, c: u8) -> usize {
        self.bytes(&[0x0f, 0x80 | c]);
        let at = self.len();
        self.u32(0);
        at
    }
    /// Jcc rel8; returns the offset of the rel8 field.
    pub fn jcc8(&mut self, c: u8) -> usize {
        self.bytes(&[0x70 | c, 0]);
        self.len() - 1
    }
    pub fn jmp8(&mut self) -> usize {
        self.bytes(&[0xeb, 0]);
        self.len() - 1
    }
    /// Point the rel32 at `at` to `target` (both offsets in this buffer).
    pub fn patch32(&mut self, at: usize, target: usize) {
        self.labels.push(target);
        self.label_set.insert(target);
        let rel = (target as i64 - (at as i64 + 4)) as i32;
        self.code[at..at + 4].copy_from_slice(&rel.to_le_bytes());
    }
    pub fn patch8(&mut self, at: usize, target: usize) {
        self.labels.push(target);
        self.label_set.insert(target);
        let rel = target as i64 - (at as i64 + 1);
        let rel = i8::try_from(rel).expect("rel8 out of range");
        self.code[at] = rel as u8;
    }
    /// Pad with NOPs so the next emitted byte is at a multiple of `n` plus `phase`.
    pub fn align(&mut self, n: usize, phase: usize) {
        while self.len() % n != phase % n {
            self.byte(0x90);
        }
    }

    // ---- SSE ----
    /// Generic SSE op: `prefix 0F opcode`, xmm reg, rm (xmm or memory).
    pub fn sse(&mut self, prefix: Option<u8>, opcode: &[u8], reg: u8, rm: Rm) {
        let p: &[u8] = match prefix {
            Some(ref b) => std::slice::from_ref(b),
            None => &[],
        };
        let mut op = [0x0f, 0, 0, 0];
        op[1..=opcode.len()].copy_from_slice(opcode);
        self.encode(p, false, &op[..=opcode.len()], reg, rm, false);
    }
    /// SSE op with REX.W (MOVQ, CVTSI2SD r64, PEXTRQ, ...).
    pub fn sse_w(&mut self, prefix: Option<u8>, opcode: &[u8], reg: u8, rm: Rm) {
        let p: &[u8] = match prefix {
            Some(ref b) => std::slice::from_ref(b),
            None => &[],
        };
        let mut op = [0x0f, 0, 0, 0];
        op[1..=opcode.len()].copy_from_slice(opcode);
        self.encode(p, true, &op[..=opcode.len()], reg, rm, false);
    }
    pub fn movdqu_load(&mut self, x: u8, m: Mem) {
        self.sse(Some(0xf3), &[0x6f], x, Rm::Mem(m));
    }
    pub fn movdqu_store(&mut self, m: Mem, x: u8) {
        self.sse(Some(0xf3), &[0x7f], x, Rm::Mem(m));
    }
    pub fn movq_load(&mut self, x: u8, m: Mem) {
        // MOVQ xmm, m64 (F3 0F 7E): zeroes the upper half.
        self.sse(Some(0xf3), &[0x7e], x, Rm::Mem(m));
    }
    pub fn movq_store(&mut self, m: Mem, x: u8) {
        self.sse(Some(0x66), &[0xd6], x, Rm::Mem(m));
    }
    pub fn movd_load(&mut self, x: u8, m: Mem) {
        self.sse(Some(0x66), &[0x6e], x, Rm::Mem(m));
    }
    pub fn movd_store(&mut self, m: Mem, x: u8) {
        self.sse(Some(0x66), &[0x7e], x, Rm::Mem(m));
    }
    /// MOVQ xmm, r64
    pub fn movq_xr(&mut self, x: u8, r: u8) {
        self.sse_w(Some(0x66), &[0x6e], x, Rm::Reg(r));
    }
    /// MOVQ r64, xmm
    pub fn movq_rx(&mut self, r: u8, x: u8) {
        self.sse_w(Some(0x66), &[0x7e], x, Rm::Reg(r));
    }
    /// MOVD xmm, r32
    pub fn movd_xr(&mut self, x: u8, r: u8) {
        self.sse(Some(0x66), &[0x6e], x, Rm::Reg(r));
    }
    /// MOVD r32, xmm
    pub fn movd_rx(&mut self, r: u8, x: u8) {
        self.sse(Some(0x66), &[0x7e], x, Rm::Reg(r));
    }
    pub fn pshufb(&mut self, x: u8, rm: Rm) {
        self.sse(Some(0x66), &[0x38, 0x00], x, rm);
    }
    pub fn sse_imm(&mut self, prefix: Option<u8>, opcode: &[u8], reg: u8, rm: Rm, imm: u8) {
        self.sse(prefix, opcode, reg, rm);
        self.byte(imm);
    }
    pub fn sse_w_imm(&mut self, prefix: Option<u8>, opcode: &[u8], reg: u8, rm: Rm, imm: u8) {
        self.sse_w(prefix, opcode, reg, rm);
        self.byte(imm);
    }
    pub fn stmxcsr(&mut self, m: Mem) {
        self.encode(&[], false, &[0x0f, 0xae], 3, Rm::Mem(m), false);
    }
    pub fn ldmxcsr(&mut self, m: Mem) {
        self.encode(&[], false, &[0x0f, 0xae], 2, Rm::Mem(m), false);
    }
    /// LOCK prefix for the next instruction.
    pub fn lock(&mut self) {
        self.byte(0xf0);
    }
    /// LOCK CMPXCHG [m], r (compares RAX).
    pub fn lock_cmpxchg(&mut self, w: bool, m: Mem, r: u8) {
        self.lock();
        self.encode(&[], w, &[0x0f, 0xb1], r, Rm::Mem(m), false);
    }
    pub fn lock_cmpxchg8(&mut self, m: Mem, r: u8) {
        self.lock();
        self.encode(&[], false, &[0x0f, 0xb0], r, Rm::Mem(m), true);
    }
    pub fn lock_cmpxchg16(&mut self, m: Mem, r: u8) {
        self.byte(0x66);
        self.lock();
        self.encode(&[], false, &[0x0f, 0xb1], r, Rm::Mem(m), false);
    }
    /// LOCK XADD [m], r
    pub fn lock_xadd(&mut self, w: bool, m: Mem, r: u8) {
        self.lock();
        self.encode(&[], w, &[0x0f, 0xc1], r, Rm::Mem(m), false);
    }
    pub fn lock_xadd8(&mut self, m: Mem, r: u8) {
        self.lock();
        self.encode(&[], false, &[0x0f, 0xc0], r, Rm::Mem(m), true);
    }
    pub fn lock_xadd16(&mut self, m: Mem, r: u8) {
        self.byte(0x66);
        self.lock();
        self.encode(&[], false, &[0x0f, 0xc1], r, Rm::Mem(m), false);
    }
    /// LOCK CMPXCHG16B [m] (RDX:RAX vs, RCX:RBX new).
    pub fn lock_cmpxchg16b(&mut self, m: Mem) {
        self.lock();
        self.encode(&[], true, &[0x0f, 0xc7], 1, Rm::Mem(m), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encodings() {
        let mut a = Asm::default();
        a.mov_rm(true, RAX, Mem::base(RBP, 0x10));
        assert_eq!(a.code, [0x48, 0x8b, 0x45, 0x10]);
        let mut a = Asm::default();
        a.mov_rm(true, R8, Mem::indexed(R15, R12, 1, 0));
        assert_eq!(a.code, [0x4f, 0x8b, 0x04, 0x27]);
        let mut a = Asm::default();
        a.mov_rm(false, RAX, Mem::base(R13, 0));
        assert_eq!(a.code, [0x41, 0x8b, 0x45, 0x00]);
        let mut a = Asm::default();
        a.mov_rm(false, RAX, Mem::base(R12, 0x100));
        assert_eq!(a.code, [0x41, 0x8b, 0x84, 0x24, 0, 1, 0, 0]);
        let mut a = Asm::default();
        a.alu_rr(Alu::Sub, true, RAX, RDX);
        assert_eq!(a.code, [0x48, 0x29, 0xd0]);
        let mut a = Asm::default();
        a.mov8_mr(Mem::base(RAX, 0), RSI);
        assert_eq!(a.code, [0x40, 0x88, 0x30]);
        let mut a = Asm::default();
        a.setcc(cc::O, RAX);
        assert_eq!(a.code, [0x0f, 0x90, 0xc0]);
        let mut a = Asm::default();
        a.movdqu_load(1, Mem::base(RBP, 0x200));
        assert_eq!(a.code, [0xf3, 0x0f, 0x6f, 0x8d, 0, 2, 0, 0]);
        let mut a = Asm::default();
        a.movdqu_load(9, Mem::indexed(R15, RCX, 1, 0));
        assert_eq!(a.code, [0xf3, 0x45, 0x0f, 0x6f, 0x0c, 0x0f]);
        let mut a = Asm::default();
        a.mov_ri(R9, 0x1_0000_0000);
        assert_eq!(a.code, [0x49, 0xb9, 0, 0, 0, 0, 1, 0, 0, 0]);
    }
}
