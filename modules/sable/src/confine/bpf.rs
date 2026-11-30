//! A small classic-BPF assembler for seccomp filters, with labels.
//!
//! Conditional jumps reach at most 255 instructions, so syscall dispatch is
//! laid out as `jeq NR, 0, 1; ja BLOCK` pairs (BPF_JA takes a 32-bit offset)
//! and argument checks stay inside their own short blocks.

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Insn {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

const LD_W_ABS: u16 = 0x20;
const ALU_AND_K: u16 = 0x54;
const JMP_JA: u16 = 0x05;
const JMP_JEQ_K: u16 = 0x15;
const JMP_JGE_K: u16 = 0x35;
const RET_K: u16 = 0x06;

/// `struct seccomp_data` offsets.
pub const NR: u32 = 0;
pub const ARCH: u32 = 4;
pub const IP_LO: u32 = 8;
pub const IP_HI: u32 = 12;
pub fn arg_lo(i: u8) -> u32 {
    16 + 8 * i as u32
}
pub fn arg_hi(i: u8) -> u32 {
    20 + 8 * i as u32
}

pub const RET_KILL_PROCESS: u32 = 0x8000_0000;
pub const RET_TRAP: u32 = 0x0003_0000;
pub const RET_ERRNO: u32 = 0x0005_0000;
pub const RET_ALLOW: u32 = 0x7fff_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(usize);

enum Item {
    Fixed(Insn),
    /// Conditional jump: (code, k, true target, false target); None falls through.
    Cond(u16, u32, Option<Label>, Option<Label>),
    Ja(Label),
}

#[derive(Default)]
pub struct Asm {
    items: Vec<Item>,
    labels: Vec<Option<usize>>,
}

impl Asm {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() - 1)
    }
    pub fn bind(&mut self, l: Label) {
        assert!(self.labels[l.0].is_none(), "label bound twice");
        self.labels[l.0] = Some(self.items.len());
    }
    pub fn ld(&mut self, off: u32) {
        self.items.push(Item::Fixed(Insn {
            code: LD_W_ABS,
            jt: 0,
            jf: 0,
            k: off,
        }));
    }
    pub fn and(&mut self, mask: u32) {
        self.items.push(Item::Fixed(Insn {
            code: ALU_AND_K,
            jt: 0,
            jf: 0,
            k: mask,
        }));
    }
    pub fn ret(&mut self, action: u32) {
        self.items.push(Item::Fixed(Insn {
            code: RET_K,
            jt: 0,
            jf: 0,
            k: action,
        }));
    }
    pub fn jeq(&mut self, k: u32, t: Option<Label>, f: Option<Label>) {
        self.items.push(Item::Cond(JMP_JEQ_K, k, t, f));
    }
    pub fn jge(&mut self, k: u32, t: Option<Label>, f: Option<Label>) {
        self.items.push(Item::Cond(JMP_JGE_K, k, t, f));
    }
    pub fn ja(&mut self, l: Label) {
        self.items.push(Item::Ja(l));
    }

    pub fn finish(self) -> Result<Vec<Insn>, String> {
        let at = |l: Label| -> Result<usize, String> {
            self.labels[l.0].ok_or_else(|| "seccomp: unbound label".to_string())
        };
        let mut out = Vec::with_capacity(self.items.len());
        for (i, item) in self.items.iter().enumerate() {
            out.push(match *item {
                Item::Fixed(x) => x,
                Item::Ja(l) => {
                    let to = at(l)?;
                    if to <= i {
                        return Err("seccomp: backward jump".into());
                    }
                    Insn {
                        code: JMP_JA,
                        jt: 0,
                        jf: 0,
                        k: (to - i - 1) as u32,
                    }
                }
                Item::Cond(code, k, t, f) => {
                    let off = |l: Option<Label>| -> Result<u8, String> {
                        let Some(l) = l else { return Ok(0) };
                        let to = at(l)?;
                        if to <= i || to - i - 1 > 255 {
                            return Err(format!(
                                "seccomp: conditional jump from {i} to {to} out of reach"
                            ));
                        }
                        Ok((to - i - 1) as u8)
                    };
                    Insn {
                        code,
                        jt: off(t)?,
                        jf: off(f)?,
                        k,
                    }
                }
            });
        }
        if out.len() > 4096 {
            return Err(format!("seccomp: filter of {} instructions", out.len()));
        }
        Ok(out)
    }
}

/// A tiny interpreter for the subset above, so tests can check a program
/// without installing it.
pub fn run(prog: &[Insn], data: &[u8; 64]) -> u32 {
    let mut a: u32 = 0;
    let mut pc = 0usize;
    loop {
        let x = prog[pc];
        pc += 1;
        match x.code {
            LD_W_ABS => {
                let o = x.k as usize;
                a = u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
            }
            ALU_AND_K => a &= x.k,
            JMP_JA => pc += x.k as usize,
            JMP_JEQ_K => pc += if a == x.k { x.jt } else { x.jf } as usize,
            JMP_JGE_K => pc += if a >= x.k { x.jt } else { x.jf } as usize,
            RET_K => return x.k,
            c => panic!("unknown BPF op {c:#x}"),
        }
    }
}
