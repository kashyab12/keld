//! Load-time classification of every word in the guest's executable ranges.
//!
//! The host runs a word directly only when the reference interpreter decodes it
//! and its native effect on Linux is identical. Everything else becomes a branch
//! to a per-site stub that hands the original instruction to the interpreter.
use crate::{
    fp::FpOp,
    isa::{Op, decode},
    macho::Image,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    /// `svc`: Darwin `svc #0x80` (number in x16) and Sable's registered
    /// provider service immediates. Linux would treat them as Linux syscalls.
    Svc,
    /// MRS/MSR FPCR/FPSR: the reference state models FPCR = 0 only.
    FpSystem,
    /// Names x18, which holds the native context pointer (Darwin's platform
    /// register; the guest sees the interpreter's shadow value).
    X18,
    /// Not in the reference subset: MRS TPIDRRO_EL0 (Darwin TLS), other system
    /// registers, barriers/hints other than NOP, exclusives, SIMD forms, BRK,
    /// HVC, UDF, ... The interpreter rejects them exactly as it would itself.
    Unsupported,
}

pub struct Scan {
    pub sites: Vec<(u64, Why)>,
    /// Words that guest literal loads read as data; never rewritten.
    pub data: BTreeSet<u64>,
}

fn gp(op: &Op) -> Vec<u8> {
    match *op {
        Op::Indirect { reg, .. } | Op::Literal { reg, .. } | Op::Return { reg } => vec![reg],
        Op::MemoryReg {
            reg, base, index, ..
        } => vec![reg, base, index],
        Op::MovWide { dst, .. } | Op::Address { dst, .. } => vec![dst],
        Op::AddImm { dst, src, .. }
        | Op::LogicalImm { dst, src, .. }
        | Op::UnsignedBitfield { dst, src, .. }
        | Op::DataProc1 { dst, src, .. }
        | Op::SignedBitfield { dst, src, .. } => vec![dst, src],
        Op::AddReg { dst, lhs, rhs, .. }
        | Op::OrReg { dst, lhs, rhs, .. }
        | Op::Logical { dst, lhs, rhs, .. }
        | Op::CondSelect { dst, lhs, rhs, .. }
        | Op::DataProc2 { dst, lhs, rhs, .. }
        | Op::Extract { dst, lhs, rhs, .. } => vec![dst, lhs, rhs],
        Op::CondCompare { lhs, rhs, .. } => vec![lhs, rhs],
        Op::Memory { reg, base, .. } => vec![reg, base],
        Op::Pair {
            first,
            second,
            base,
            ..
        } => vec![first, second, base],
        Op::TestBranch { reg, .. } | Op::CompareBranch { reg, .. } => vec![reg],
        Op::MulAdd {
            dst, lhs, rhs, acc, ..
        } => vec![dst, lhs, rhs, acc],
        Op::SignedLoad {
            reg, base, index, ..
        } => {
            let mut r = vec![reg, base];
            r.extend(index.map(|i| i.0));
            r
        }
        Op::Fp(fp) => match fp {
            FpOp::Memory { base, .. } | FpOp::Pair { base, .. } => vec![base],
            FpOp::MemoryReg { base, index, .. } => vec![base, index],
            FpOp::ToGeneral { dst, .. } | FpOp::ToInt { dst, .. } => vec![dst],
            FpOp::FromGeneral { src, .. } | FpOp::FromInt { src, .. } => vec![src],
            FpOp::System { rt, .. } => vec![rt],
            _ => Vec::new(),
        },
        Op::CondBranch { .. } | Op::Branch { .. } | Op::Svc | Op::Nop => Vec::new(),
    }
}

/// Classify one decoded word; `None` means it runs natively.
pub fn classify(word: u32, pc: u64) -> Option<Why> {
    match decode(word, pc) {
        Err(_) => Some(Why::Unsupported),
        Ok(Op::Svc) => Some(Why::Svc),
        Ok(Op::Fp(FpOp::System { .. })) => Some(Why::FpSystem),
        Ok(op) if gp(&op).contains(&18) => Some(Why::X18),
        Ok(_) => None,
    }
}

pub fn scan(image: &Image) -> crate::Result<Scan> {
    let mut data = BTreeSet::new();
    let mut candidates = Vec::new();
    for (start, len) in image.code_ranges() {
        for pc in (start..start + len).step_by(4) {
            let word = image.instruction(pc)?;
            match decode(word, pc) {
                Ok(Op::Literal { address, bytes, .. }) => {
                    for w in (address & !3..address + u64::from(bytes)).step_by(4) {
                        data.insert(w);
                    }
                }
                Ok(Op::Fp(FpOp::Literal { address, size, .. })) => {
                    for w in (address & !3..address + u64::from(size)).step_by(4) {
                        data.insert(w);
                    }
                }
                _ => {}
            }
            if let Some(why) = classify(word, pc) {
                candidates.push((pc, why));
            }
        }
    }
    let sites = candidates
        .into_iter()
        .filter(|(pc, _)| !data.contains(pc))
        .collect();
    Ok(Scan { sites, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn darwin_specific_words_trap_and_ordinary_code_runs_natively() {
        // svc #0x80, a Sable service immediate, MRS TPIDRRO_EL0, MRS TPIDR_EL0,
        // MSR TPIDR_EL0, MRS FPCR, BRK, DC ZVA, PACIASP, LDXR.
        for word in [
            0xd400_1001,
            crate::objc::GET_CLASS,
            0xd53b_d060,
            0xd53b_d040,
            0xd51b_d040,
            0xd53b_4400,
            0xd420_0000,
            0xd50b_7420,
            0xd503_233f,
            0xc85f_7c00,
        ] {
            assert!(classify(word, 0x1000).is_some(), "{word:#x}");
        }
        assert_eq!(classify(0xd400_1001, 0), Some(Why::Svc));
        assert_eq!(classify(0xd53b_4400, 0), Some(Why::FpSystem));
        // str x18, [x19, #256]; mov x0, x18; add x18, x0, #1
        for word in [0xf900_8272, 0xaa12_03e0, 0x9100_0412] {
            assert_eq!(classify(word, 0), Some(Why::X18), "{word:#x}");
        }
        // add x0, x1, #1; ldp x29, x30, [sp], #16; ret; fadd d0, d1, d2; nop
        for word in [
            0x9100_0420,
            0xa8c1_7bfd,
            0xd65f_03c0,
            0x1e62_2820,
            0xd503_201f,
        ] {
            assert_eq!(classify(word, 0), None, "{word:#x}");
        }
    }
}
