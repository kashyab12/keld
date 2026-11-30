//! Block translation: A64 words -> x86-64 code for one basic block.
use super::{
    OFF_EXCL_ADDR, OFF_EXCL_SIZE, OFF_EXCL_VAL, OFF_EXIT_INFO, OFF_FLAGS, OFF_FPCR, OFF_FPSR,
    OFF_HOST_RSP, OFF_IBTC, OFF_MEM_BASE, OFF_PC, OFF_REMAINING, OFF_SCRATCH, OFF_SHADOW_LIMIT,
    OFF_SHADOW_RSP, OFF_SHADOW_TOP, OFF_SP, OFF_TPIDR, OFF_TPIDRRO, OFF_V, Options, State, interp,
    reason,
    x86::{self, Alu, Asm, Mem, RAX, RBP, RCX, RDX, RSP, Rm, Shift, cc},
};

/// Guest register -> host register. Index 0-30 = X0-X30, 31 = SP.
/// Chosen from register-operand frequency in the iOS frameworks (docs/xjit.md).
mod fp_native;
mod fpv_native;
mod int_native;

pub(crate) const MAP: [(u8, u8); 3] = [(0, x86::RBX), (1, x86::RSI), (31, x86::R14)];

/// With guest addresses equal to host addresses (Linux runner, Darwin), R15
/// needs no memory base and holds X30 (LR).
pub(crate) const MAP_ID: [(u8, u8); 4] =
    [(0, x86::RBX), (1, x86::RSI), (31, x86::R14), (30, x86::R15)];

/// Host registers allocated per block to the guest registers that block uses
/// most (loaded at block entry, written back at exits and helper calls).
const R11: u8 = x86::R11;
const R15: u8 = x86::R15;

const POOL: [u8; 6] = [x86::RDI, x86::R8, x86::R9, x86::R10, x86::R12, x86::R13];

const fn host_table(map: &[(u8, u8)]) -> [u8; 32] {
    let mut t = [0xffu8; 32];
    let mut i = 0;
    while i < map.len() {
        t[map[i].0 as usize] = map[i].1;
        i += 1;
    }
    t
}
const HOST: [u8; 32] = host_table(&MAP);
const HOST_ID: [u8; 32] = host_table(&MAP_ID);

fn map_for(identity: bool) -> &'static [(u8, u8)] {
    if identity { &MAP_ID } else { &MAP }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Target {
    Exit,
    #[allow(dead_code)]
    Entry,
}

pub(crate) struct Block {
    pub code: Vec<u8>,
    /// rel32 fields that jump to shared code (exit trampoline).
    pub abs_jumps: Vec<(usize, Target)>,
    /// imm64 fields holding a block-relative offset to be made absolute.
    pub self_addrs: Vec<usize>,
    pub guest_len: usize,
    /// Contiguous guest ranges (start, words) the block covers.
    pub ranges: Vec<(u64, usize)>,
    /// The block may read NZCV before writing it (predecessors that defer
    /// their flag store must save it before entering).
    pub reads_flags: bool,
    /// (code offset, guest PC) at each instruction start, ascending.
    pub pc_map: Vec<(u32, u64, u32)>,
    /// Block-local register allocation (guest -> host, 0xff none).
    pub local: [u8; 32],
    /// imm64 fields holding the helper's host address (process-specific).
    pub helper_sites: Vec<usize>,
    /// Every guest word the translation depends on, as (PC, word): a stored
    /// translation is valid where guest memory still holds exactly these.
    pub check: Vec<(u64, u32)>,
    /// Offset of the stub an invalidated block's entry is redirected to.
    pub dead_off: usize,
}

/// Entry and exit trampolines. Returns (code, exit offset).
/// entry(state: RDI, code: RSI) -> EAX.
pub(crate) fn trampolines(identity: bool) -> (Vec<u8>, usize) {
    let mut a = Asm::default();
    for r in [x86::RBX, RBP, x86::R12, x86::R13, x86::R14, R15] {
        a.push(r);
    }
    a.alu_ri(Alu::Sub, true, RSP, 8);
    a.mov_rr(true, RBP, x86::RDI);
    // Translated code runs on the thread's shadow stack.
    a.mov_mr(true, Mem::base(RBP, OFF_HOST_RSP), RSP);
    a.mov_rm(true, RSP, Mem::base(RBP, OFF_SHADOW_RSP));
    a.mov_rr(true, R11, x86::RSI);
    load_mapped(&mut a, identity);
    if !identity {
        a.mov_rm(true, R15, Mem::base(RBP, OFF_MEM_BASE));
    }
    a.jmp_r(R11);
    let exit = a.len();
    store_mapped(&mut a, identity);
    a.mov_mr(true, Mem::base(RBP, OFF_SHADOW_RSP), RSP);
    a.mov_rm(true, RSP, Mem::base(RBP, OFF_HOST_RSP));
    a.alu_ri(Alu::Add, true, RSP, 8);
    for r in [R15, x86::R14, x86::R13, x86::R12, RBP, x86::RBX] {
        a.pop(r);
    }
    a.ret();
    (a.code, exit)
}

fn goff(r: u8) -> i32 {
    if r == 31 { OFF_SP } else { i32::from(r) * 8 }
}

fn load_mapped(a: &mut Asm, identity: bool) {
    for &(g, h) in map_for(identity) {
        a.mov_rm(true, h, Mem::base(RBP, goff(g)));
    }
}
fn store_mapped(a: &mut Asm, identity: bool) {
    for &(g, h) in map_for(identity) {
        a.mov_mr(true, Mem::base(RBP, goff(g)), h);
    }
}

thread_local! {
    /// Set while emitting an instruction whose V registers may live in xmm
    /// (block-local V allocation): State's copy may be stale, so a direct
    /// State V access there is a translator bug.
    static VREG_RESIDENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// State V register `n`, for code that is not V-register resident.
fn vreg(n: u32) -> Mem {
    assert!(
        !VREG_RESIDENT.with(|c| c.get()),
        "xjit: direct State V access in a V-register-resident instruction"
    );
    vreg_raw(n)
}
fn vreg_raw(n: u32) -> Mem {
    Mem::base(RBP, OFF_V + 16 * n as i32)
}
pub(super) fn vreg_resident() -> bool {
    VREG_RESIDENT.with(|c| c.get())
}

/// AVX-512VL is present, so xmm16-31 can hold V registers.
fn evex() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| {
        std::env::var("SABLE_XJIT_VREGS").map_or(true, |v| v != "0")
            && std::is_x86_feature_detected!("avx512f")
            && std::is_x86_feature_detected!("avx512vl")
    })
}
/// EVEX.128.0F.W1 register to register (xmm0-31): `op` 0x6F with pp 66
/// (VMOVDQA64 dst, src) or 0x7E with pp F3 (VMOVQ dst, src: upper zeroed).
fn evex_rr(a: &mut Asm, f3: bool, op: u8, dst: u8, src: u8) {
    let p0 = ((!(dst >> 3) & 1) << 7)
        | ((!(src >> 4) & 1) << 6)
        | ((!(src >> 3) & 1) << 5)
        | ((!(dst >> 4) & 1) << 4)
        | 1;
    let p1 = 0xfc | if f3 { 2 } else { 1 };
    a.bytes(&[0x62, p0, p1, 0x08, op, 0xc0 | ((dst & 7) << 3) | (src & 7)]);
}
/// VMOVDQU64 xmm(0-31) to or from [rbp + disp32].
fn evex_mem(a: &mut Asm, store: bool, x: u8, disp: i32) {
    let p0 = ((!(x >> 3) & 1) << 7) | 0x60 | ((!(x >> 4) & 1) << 4) | 1;
    a.bytes(&[
        0x62,
        p0,
        0xfe,
        0x08,
        if store { 0x7f } else { 0x6f },
        0x80 | ((x & 7) << 3) | 5,
    ]);
    a.bytes(&disp.to_le_bytes());
}

/// The instruction reads or writes SIMD/FP registers.
fn touches_v(w: u32) -> bool {
    (w >> 25) & 7 == 7 || (w & 0x0a00_0000 == 0x0800_0000 && w & (1 << 26) != 0)
}
/// The V registers an instruction that touches V can name: Rt (and Rt2) for
/// loads and stores, four consecutive from Rt for structure loads/stores, else
/// the Rd/Rn/Rm/Ra fields (an over-approximation).
fn v_fields(w: u32) -> u32 {
    let bit = |r: u32| 1u32 << (r & 31);
    let rt = w & 31;
    if w & 0x0a00_0000 == 0x0800_0000 {
        if w & 0xbe00_0000 == 0x0c00_0000 {
            return (0..4).fold(0, |m, k| m | bit(rt + k));
        }
        if w & 0x3a00_0000 == 0x2800_0000 {
            return bit(rt) | bit((w >> 10) & 31);
        }
        return bit(rt);
    }
    bit(rt) | bit((w >> 5) & 31) | bit((w >> 16) & 31) | bit((w >> 10) & 31)
}

/// AdvSIMD vector data processing (not copy/DUP/INS): every native emitter
/// in this group reaches V registers only through vload/vstore/vsrc, so its
/// V registers can stay in xmm.
fn v_resident_class(w: u32) -> bool {
    w & 0x9e00_0000 == 0x0e00_0000 && w & 0x9fe0_8400 != 0x0e00_0400
        // scalar FP data processing, conversions and fused multiply-add
        || w & 0x5e00_0000 == 0x1e00_0000
}

pub(crate) fn sext(value: u64, bits: u32) -> i64 {
    ((value << (64 - bits)) as i64) >> (64 - bits)
}

pub(crate) use super::interp::bit_mask;

/// Map an A64 condition to the x86 condition code (with the inverted-carry
/// flag image). None for AL/NV.
pub(crate) fn x86_cond(c: u32) -> Option<u8> {
    Some(match c {
        0 => cc::E,
        1 => cc::NE,
        2 => cc::AE,
        3 => cc::B,
        4 => cc::S,
        5 => cc::NS,
        6 => cc::O,
        7 => cc::NO,
        8 => cc::A,
        9 => cc::BE,
        10 => cc::GE,
        11 => cc::L,
        12 => cc::G,
        13 => cc::LE,
        _ => return None,
    })
}

/// What an instruction does to NZCV, for in-block liveness.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FlagUse {
    reads: bool,
    writes: bool,
}

fn flag_use(w: u32) -> FlagUse {
    let none = FlagUse {
        reads: false,
        writes: false,
    };
    let write = FlagUse {
        reads: false,
        writes: true,
    };
    let read = FlagUse {
        reads: true,
        writes: false,
    };
    // add/sub imm, shifted, extended with S
    if w & 0x1f00_0000 == 0x1100_0000 && w & 0x0080_0000 == 0 {
        return if w & (1 << 29) != 0 { write } else { none };
    }
    if w & 0x1f00_0000 == 0x0b00_0000 {
        return if w & (1 << 29) != 0 { write } else { none };
    }
    if w & 0x1f80_0000 == 0x1200_0000 {
        return if (w >> 29) & 3 == 3 { write } else { none };
    }
    if w & 0x1f00_0000 == 0x0a00_0000 {
        return if (w >> 29) & 3 == 3 { write } else { none };
    }
    if w & 0x1f80_0000 == 0x1280_0000
        || w & 0x1f80_0000 == 0x1300_0000
        || w & 0x1f80_0000 == 0x1380_0000
        || w & 0x1f00_0000 == 0x1000_0000
    {
        return none;
    }
    // adc/sbc
    if w & 0x1fe0_fc00 == 0x1a00_0000 {
        return FlagUse {
            reads: true,
            writes: w & (1 << 29) != 0,
        };
    }
    // ccmp/ccmn
    if w & 0x1fe0_0000 == 0x1a40_0000 && w & (1 << 29) != 0 {
        return FlagUse {
            reads: true,
            writes: true,
        };
    }
    // csel family
    if w & 0x1fe0_0000 == 0x1a80_0000 {
        return read;
    }
    // b.cond
    if w & 0xff00_0000 == 0x5400_0000 {
        return read;
    }
    // dp 1/2/3 source, branches, plain loads/stores
    if w & 0x1fe0_0000 == 0x1ac0_0000 || w & 0x1f00_0000 == 0x1b00_0000 {
        return none;
    }
    if w & 0x7c00_0000 == 0x1400_0000 {
        return none;
    }
    if w & 0x7e00_0000 == 0x3400_0000 || w & 0x7e00_0000 == 0x3600_0000 {
        // CBZ/TBZ side exits: the target may read NZCV.
        return read;
    }
    if w & 0x0a00_0000 == 0x0800_0000 && w & 0x3f00_0000 != 0x0800_0000 {
        // loads and stores other than exclusives/CAS (which don't touch NZCV either)
        return none;
    }
    if (w >> 25) & 7 == 7 {
        // SIMD/FP data processing: only FCMP/FCMPE, FCCMP and FCSEL use NZCV
        if w & 0x5f20_3c00 == 0x1e20_2000 {
            return write;
        }
        if w & 0x5f20_0c00 == 0x1e20_0400 {
            return FlagUse {
                reads: true,
                writes: true,
            };
        }
        if w & 0x5f20_0c00 == 0x1e20_0c00 {
            return read;
        }
        return none;
    }
    // Everything else (system, FP compares, helpers): assume it may read.
    read
}

/// Does this word end a basic block?
fn ends_block(w: u32) -> bool {
    w & 0x7c00_0000 == 0x1400_0000 // B, BL
        || w & 0x7e00_0000 == 0x3400_0000 // CBZ/CBNZ
        || w & 0x7e00_0000 == 0x3600_0000 // TBZ/TBNZ
        || w & 0xff00_0000 == 0x5400_0000 // B.cond / BC.cond
        || w & 0xff00_0000 == 0xd400_0000 // exception generation
        || w & 0xfe00_0000 == 0xd600_0000 // branch register
}

/// BL, BLR (and the PAC forms): in production mode a predicted call that the
/// block continues past.
fn is_call(w: u32) -> bool {
    w & 0xfc00_0000 == 0x9400_0000
        || w & 0xfe00_0000 == 0xd600_0000 && matches!((w >> 21) & 15, 1 | 9) && (w >> 16) & 31 == 31
}

/// Diagnostic bisection classes (bit per class) for SABLE_XJIT_HELPER_CLASSES.
fn helper_class(w: u32) -> u32 {
    let op0 = (w >> 25) & 0xf;
    match op0 {
        0b1000 | 0b1001 => 1, // data processing, immediate
        0b0101 | 0b1101 => 2, // data processing, register
        0b0100 | 0b0110 | 0b1100 | 0b1110 => {
            if w & (1 << 26) != 0 {
                8 // SIMD loads/stores
            } else if w & 0x3f00_0000 == 0x0800_0000 {
                64 // exclusives, LDAR/STLR, CAS
            } else if w & 0x3b00_0000 == 0x1800_0000 {
                128 // literal
            } else if w & 0x3a00_0000 == 0x2800_0000 {
                // pairs: 256 x (load, post | offset | pre) / store ..., 32-bit
                let load = w & (1 << 22) != 0;
                let mode = (w >> 23) & 3;
                if w >> 31 == 0 {
                    1 << 15
                } else {
                    256 << (if load { 0 } else { 3 }
                        + match mode {
                            1 => 0,
                            3 => 2,
                            _ => 1,
                        })
                }
            } else if w & 0x3b00_0000 == 0x3900_0000 {
                512 // unsigned immediate
            } else if w & (1 << 21) == 0 {
                1024 // unscaled / pre / post
            } else if (w >> 10) & 3 == 2 {
                2048 // register offset
            } else {
                4096 // LSE atomics, LDRAA
            }
        }
        0b1010 | 0b1011 => 16, // system (non-branch)
        _ => 32,               // FP/AdvSIMD data processing
    }
}

fn in_helper_range(pc: u64) -> bool {
    static R: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    let (lo, hi) = *R.get_or_init(|| {
        std::env::var("SABLE_XJIT_HELPER_RANGE")
            .ok()
            .and_then(|v| {
                let (a, b) = v.split_once('-')?;
                Some((
                    u64::from_str_radix(a.trim_start_matches("0x"), 16).ok()?,
                    u64::from_str_radix(b.trim_start_matches("0x"), 16).ok()?,
                ))
            })
            .unwrap_or((0, u64::MAX))
    });
    pc >= lo && pc < hi
}

fn helper_classes() -> u32 {
    static M: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *M.get_or_init(|| {
        std::env::var("SABLE_XJIT_HELPER_CLASSES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    })
}

/// Target of a conditional branch (B.cond, CBZ/CBNZ, TBZ/TBNZ) at `pc`.
fn cond_target(pc: u64, w: u32) -> u64 {
    let off = if w & 0x7e00_0000 == 0x3600_0000 {
        sext(u64::from((w >> 5) & 0x3fff), 14) << 2
    } else {
        sext(u64::from((w >> 5) & 0x7_ffff), 19) << 2
    };
    pc.wrapping_add(off as u64)
}

/// The same branch with the opposite condition, targeting the next word.
fn invert_to_next(w: u32) -> u32 {
    if w & 0x7e00_0000 == 0x3600_0000 {
        (w ^ (1 << 24)) & !(0x3fff << 5) | 1 << 5
    } else if w & 0x7e00_0000 == 0x3400_0000 {
        (w ^ (1 << 24)) & !(0x7_ffff << 5) | 1 << 5
    } else {
        (w ^ 1) & !(0x7_ffff << 5) | 1 << 5
    }
}

fn is_cond_branch(w: u32) -> bool {
    w & 0x7e00_0000 == 0x3400_0000
        || w & 0x7e00_0000 == 0x3600_0000
        || w & 0xff00_0000 == 0x5400_0000 && w & 15 < 14
}

struct Tr<'o> {
    a: Asm,
    opts: &'o Options,
    identity: bool,
    abs_jumps: Vec<(usize, Target)>,
    self_addrs: Vec<usize>,
    /// (rel32 field, target, deferred NZCV, GPR write-back mask, V write-back mask)
    stubs: Vec<(usize, u64, bool, Option<u32>, u32)>,
    pc: u64,
    word: u32,
    /// Host EFLAGS hold the guest NZCV image right now.
    flags_live: bool,
    /// (code offset right after the store, host source, guest register) of the
    /// last spill to State, for the reload peephole.
    last_put: Option<(usize, u8, u8)>,
    /// Block-local allocation: guest -> host (0xff none), and which of them
    /// the block writes (written back at exits).
    local: [u8; 32],
    local_written: u32,
    /// Pass-1 recording of unmapped register uses.
    uses: [u32; 32],
    writes: u32,
    /// Pass 1: registers whose first access is a read (need an entry load).
    read_first: u32,
    /// Pass 2: locals that need loading at entry; locals written so far.
    local_load: u32,
    dirty: u32,
    loop_head: Option<usize>,
    block_pc: u64,
    /// A direct branch back to this block's start was emitted.
    self_loop: bool,
    pc_map: Vec<(u32, u64, u32)>,
    dead_off: usize,
    thunks: Vec<usize>,
    /// Per instruction: its flag store is pending (kept in EFLAGS); the value
    /// says whether it must still be stored after the following b.cond.
    pending: Vec<Option<bool>>,
    /// Flags not yet saved, and whether they are needed after the b.cond.
    pend_need: Option<(usize, bool)>,
    /// NZCV in host EFLAGS is newer than State (exit stubs must save it).
    reads_flags_entry: bool,
    cur: usize,
    deferred: bool,
    put_gen: u32,
    flushed: Option<(u32, usize)>,
    flushed_at: Option<usize>,
    /// The current instruction's flag result must be stored to State.
    store_flags: bool,
    /// Write-through cache of guest V registers in xmm8-15 (0xff: none):
    /// State always holds the value, the xmm copy only saves the reload.
    vc: [u8; 32],
    vc_rr: u8,
    /// This instruction kept the V cache exact (set by cache-aware emitters).
    vaware: bool,
    /// This instruction has a slow path (helper), so the cache must go.
    vno: bool,
    /// Block-local V allocation: guest V -> xmm16-31 (0xff: none).
    vlocal: [u8; 32],
    /// V locals loaded at entry, and those the block writes.
    vl_load: u32,
    /// V locals whose xmm copy is newer than State here.
    vdirty: u32,
    /// Pass 1: V register uses through the accessors.
    vuses: [u16; 32],
    vread_first: u32,
    vwrites: u32,
    /// The previous instruction accessed State V directly: reload the V
    /// locals before this one. Emitted after this instruction's pc_map entry,
    /// so a tagged-pointer retry (which resumes there) reloads them too.
    vreload_pending: u32,
    /// Pass 1: (instruction index, guest register, is V) of every counted use,
    /// and the index of the last branch back to the loop head.
    use_log: Vec<(u16, u8, bool)>,
    helper_sites: Vec<usize>,
    last_loop: Option<usize>,
    /// V locals written through vstore by the current instruction.
    vstored: u32,
}

pub(crate) fn translate(pc: u64, mem_base: u64, opts: &Options) -> Result<Block, String> {
    if opts.identity && mem_base != 0 {
        return Err("xjit: identity-mapped translator used with a memory base".into());
    }
    let mut words = Vec::new();
    // Guest PC of each word: a trace follows up to two backward conditional
    // branches (loop back-edges), so a loop spread over two blocks becomes one
    // self-looping block whose registers stay live.
    let mut pcs = Vec::new();
    let mut check = Vec::new();
    let mut followed = 0;
    let mut at = pc;
    loop {
        // SAFETY: guest code is mapped at mem_base + pc for every PC the guest
        // can branch to; a bad PC faults like the native fetch would.
        let mut w = unsafe { ((mem_base.wrapping_add(at)) as *const u32).read_unaligned() };
        check.push((at, w));
        let mut next = at + 4;
        if !opts.count && followed < 2 && is_cond_branch(w) && words.len() + 16 < opts.max_block {
            let target = cond_target(at, w);
            if target < at && target != pc && !pcs.contains(&target) {
                // continue at the target; the not-taken path is the side exit
                w = invert_to_next(w);
                next = target;
                followed += 1;
            }
        }
        words.push(w);
        pcs.push(at);
        at = next;
        // Conditional branches are side exits (superblocks) except in count
        // mode, where every block must execute all of its instructions.
        if ends_block(w) && (opts.count || !(is_cond_branch(w) || opts.ras && is_call(w)))
            || words.len() >= opts.max_block
        {
            break;
        }
    }
    // A CBZ/TBZ side exit keeps NZCV live only if its target may read it
    // before writing it: scan the target (within the branch's own page, so
    // only memory the guest is running from is read).
    let peeked = std::cell::RefCell::new(Vec::new());
    let target_reads = |from: u64, t: u64| -> bool {
        for k in 0..12u64 {
            let at = t.wrapping_add(4 * k);
            if at >> 12 != from >> 12 {
                return true;
            }
            // SAFETY: the page holding the branch itself is mapped guest code.
            let w = unsafe { ((mem_base.wrapping_add(at)) as *const u32).read_unaligned() };
            peeked.borrow_mut().push((at, w));
            let u = flag_use(w);
            if u.reads || ends_block(w) {
                return true;
            }
            if u.writes {
                return false;
            }
        }
        true
    };
    let uses: Vec<FlagUse> = words
        .iter()
        .enumerate()
        .map(|(i, &w)| {
            let mut u = flag_use(w);
            if w & 0x7e00_0000 == 0x3400_0000 || w & 0x7e00_0000 == 0x3600_0000 {
                u.reads = target_reads(pcs[i], cond_target(pcs[i], w));
            }
            u
        })
        .collect();
    // A flag result is dead if a later instruction in this block overwrites
    // NZCV before anything reads it.
    let n = words.len();
    // live_from[j]: NZCV may be read at or after instruction j before being
    // overwritten (live out of the block by default).
    let mut live_from = vec![true; n + 2];
    for j in (0..n).rev() {
        live_from[j] = if uses[j].reads {
            true
        } else if uses[j].writes {
            false
        } else {
            live_from[j + 1]
        };
    }
    let store: Vec<bool> = (0..n).map(|i| live_from[i + 1]).collect();
    let reads_flags = uses
        .iter()
        .find(|u| u.reads || u.writes)
        .is_some_and(|u| u.reads);
    // `setter; b.cond`: the setter's NZCV stays in host EFLAGS; the b.cond's
    // side exit saves it in its stub, and it is stored in-line only if a
    // later instruction needs it (pending[i] = Some(need_after)).
    let simple_setter = |w: u32| {
        (w & 0x1f00_0000 == 0x1100_0000 || w & 0x1f00_0000 == 0x0b00_0000) && w & (1 << 29) != 0
            || (w & 0x1f80_0000 == 0x1200_0000 || w & 0x1f00_0000 == 0x0a00_0000)
                && (w >> 29) & 3 == 3
    };
    let pending: Vec<Option<bool>> = (0..n)
        .map(|i| {
            (opts.chain
                && i + 1 < n
                && words[i + 1] & 0xff00_0010 == 0x5400_0000
                && words[i + 1] & 15 < 14
                && simple_setter(words[i]))
            .then(|| live_from[i + 2])
        })
        .collect();
    let pass = |local: [u8; 32],
                local_written: u32,
                local_load: u32,
                looping: bool,
                vl: ([u8; 32], u32, u32)| {
        let mut t = Tr {
            a: Asm {
                code: Vec::with_capacity(4096),
                ..Asm::default()
            },
            opts,
            identity: opts.identity,
            abs_jumps: Vec::new(),
            self_addrs: Vec::new(),
            stubs: Vec::new(),
            pc,
            word: 0,
            flags_live: false,
            last_put: None,
            local,
            local_written,
            uses: [0; 32],
            writes: 0,
            read_first: 0,
            local_load,
            dirty: if looping { local_written } else { 0 },
            loop_head: None,
            block_pc: pc,
            self_loop: false,
            pc_map: Vec::new(),
            dead_off: 0,
            thunks: Vec::new(),
            pending: pending.clone(),
            pend_need: None,
            reads_flags_entry: reads_flags,
            cur: 0,
            deferred: false,
            put_gen: 0,
            flushed: None,
            flushed_at: None,
            store_flags: true,
            vc: [0xff; 32],
            vc_rr: 0,
            vaware: false,
            vno: false,
            vlocal: vl.0,
            vl_load: vl.1,
            vdirty: if looping { vl.2 } else { 0 },
            vuses: [0; 32],
            vread_first: 0,
            vwrites: 0,
            vreload_pending: 0,
            use_log: Vec::new(),
            helper_sites: Vec::new(),
            last_loop: None,
            vstored: 0,
        };
        // Patchable entry: an 8-byte NOP that invalidation replaces, in one
        // aligned 8-byte store, with a jump to the dead-block stub.
        t.a.bytes(&[0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00]);
        if opts.count {
            let n = words.len() as i32;
            t.a.alu_rmi(Alu::Cmp, true, Rm::Mem(Mem::base(RBP, OFF_REMAINING)), n);
            let skip = t.a.jcc8(cc::AE);
            t.set_pc(pc);
            t.exit(reason::BUDGET);
            let here = t.a.len();
            t.a.patch8(skip, here);
            t.a.alu_rmi(Alu::Sub, true, Rm::Mem(Mem::base(RBP, OFF_REMAINING)), n);
        }
        t.load_locals(false);
        if !opts.count {
            t.loop_head = Some(t.a.len());
        }
        let mut ended = false;
        for (i, &w) in words.iter().enumerate() {
            t.pc = pcs[i];
            // which block-local registers hold current values here
            let valid = t.local_load | t.dirty;
            t.pc_map.push((t.a.len() as u32, t.pc, valid));
            t.cur = i;
            t.word = w;
            t.store_flags = store[i];
            ended = t.insn(w);
        }
        if t.vreload_pending != 0 {
            let m = std::mem::take(&mut t.vreload_pending);
            t.vload_regs(m);
        }
        if !ended {
            t.flags_live = false;
            t.direct(pcs[words.len() - 1] + 4);
        }
        t.emit_stubs();
        t.dead_off = t.a.len();
        t.set_pc(pc);
        t.exit(reason::NEXT);
        t
    };
    // Pass 1 finds the unmapped guest registers this block uses; pass 2 gives
    // the most used ones host registers for the whole block.
    let first = pass([0xff; 32], 0, 0, false, ([0xff; 32], 0, 0));
    // Uses inside the loop body (up to the last branch back to the head)
    // count 8 times: a loop's carried registers beat the cold tail's temps.
    let (mut weight, mut vweight) = ([0u32; 32], [0u32; 32]);
    for &(i, r, v) in &first.use_log {
        let w = if first.last_loop.is_some_and(|l| i as usize <= l) {
            8
        } else {
            1
        };
        if v {
            vweight[r as usize] += w;
        } else {
            weight[r as usize] += w;
        }
    }
    let mut ranked: Vec<u8> = (0..31u8).filter(|&r| first.uses[r as usize] >= 2).collect();
    ranked.sort_by_key(|&r| (std::cmp::Reverse(weight[r as usize]), r));
    let mut local = [0xffu8; 32];
    let mut written = 0u32;
    let mut load = 0u32;
    for (&g, &h) in ranked.iter().zip(POOL.iter()) {
        local[g as usize] = h;
        written |= first.writes & (1 << g);
        // Around a back-edge every local is live at entry, so a loop block
        // loads them all and treats every written one as dirty throughout.
        load |= if first.self_loop {
            1 << g
        } else {
            first.read_first & (1 << g)
        };
    }
    // V registers: the most used ones get xmm16-31 (EVEX) for the block.
    let mut vl = ([0xffu8; 32], 0u32, 0u32);
    if evex() {
        let mut vr: Vec<u8> = (0..32u8)
            .filter(|&r| first.vuses[r as usize] >= 2)
            .collect();
        vr.sort_by_key(|&r| (std::cmp::Reverse(vweight[r as usize]), r));
        for (k, &g) in vr.iter().take(16).enumerate() {
            vl.0[g as usize] = 16 + k as u8;
            vl.2 |= first.vwrites & (1 << g);
            vl.1 |= if first.self_loop {
                1 << g
            } else {
                first.vread_first & (1 << g)
            };
        }
    }
    let t = if ranked.is_empty() && vl.0 == [0xff; 32] {
        first
    } else {
        pass(local, written, load, first.self_loop, vl)
    };
    Ok(Block {
        code: t.a.code,
        abs_jumps: t.abs_jumps,
        self_addrs: t.self_addrs,
        guest_len: words.len(),
        ranges: {
            let mut r: Vec<(u64, usize)> = Vec::new();
            for &p in &pcs {
                match r.last_mut() {
                    Some((s, n)) if *s + 4 * *n as u64 == p => *n += 1,
                    _ => r.push((p, 1)),
                }
            }
            r
        },
        reads_flags,
        pc_map: t.pc_map,
        local: t.local,
        helper_sites: t.helper_sites,
        check: {
            check.extend(peeked.into_inner());
            check
        },
        dead_off: t.dead_off,
    })
}

impl Tr<'_> {
    // ---------- infrastructure ----------
    fn host(&self, r: u8, sp: bool) -> Option<u8> {
        if r == 31 && !sp {
            return None;
        }
        let h = if self.identity {
            HOST_ID[r as usize]
        } else {
            HOST[r as usize]
        };
        if h != 0xff {
            return Some(h);
        }
        let l = self.local[r as usize];
        (l != 0xff).then_some(l)
    }
    fn mark_dirty(&mut self, r: u8) {
        self.put_gen += 1;
        if r < 31 && self.local[r as usize] != 0xff {
            self.dirty |= 1 << r;
        }
    }
    /// Pass 1: note a use of an unmapped guest register.
    fn note(&mut self, r: u8, write: bool) {
        if r < 31 && self.host(r, false).is_none() {
            if self.uses[r as usize] == 0 && !write {
                self.read_first |= 1 << r;
            }
            self.uses[r as usize] += 1;
            self.use_log.push((self.cur as u16, r, false));
            if write {
                self.writes |= 1 << r;
            }
        }
    }
    /// Load block-local registers: at entry only those read before written,
    /// after a helper all of them (State is current for every one).
    fn load_locals(&mut self, all: bool) {
        for g in 0..31u8 {
            let h = self.local[g as usize];
            if h != 0xff && (all || self.local_load & (1 << g) != 0) {
                self.a.mov_rm(true, h, Mem::base(RBP, goff(g)));
            }
        }
        let vmask = if all { u32::MAX } else { self.vl_load };
        self.vload_regs(vmask);
    }
    /// Load V locals in `mask` from State into their xmm.
    fn vload_regs(&mut self, mask: u32) {
        for g in 0..32u32 {
            let x = self.vlocal[g as usize];
            if x != 0xff && mask & (1 << g) != 0 {
                evex_mem(&mut self.a, false, x, OFF_V + 16 * g as i32);
            }
        }
    }
    /// Store V locals in `mask` from their xmm to State.
    fn vstore_regs(&mut self, mask: u32) {
        for g in 0..32u32 {
            let x = self.vlocal[g as usize];
            if x != 0xff && mask & (1 << g) != 0 {
                evex_mem(&mut self.a, true, x, OFF_V + 16 * g as i32);
            }
        }
    }
    /// Write block-local registers the block modifies back to State.
    fn flush_locals(&mut self) {
        if self.flushed_at == Some(self.a.len())
            || self.flushed == Some((self.put_gen, self.a.labels.len()))
        {
            return;
        }
        self.flushed = Some((self.put_gen, self.a.labels.len()));
        for g in 0..31u8 {
            let h = self.local[g as usize];
            if h != 0xff && self.local_written & self.dirty & (1 << g) != 0 {
                self.a.mov_mr(true, Mem::base(RBP, goff(g)), h);
            }
        }
        self.vstore_regs(self.vdirty);
        self.flushed_at = Some(self.a.len());
    }
    /// Load guest register `r` (ZR if 31 and !sp) into host `dst`; 32-bit loads
    /// zero-extend. Never touches EFLAGS.
    fn get(&mut self, dst: u8, r: u8, sp: bool, w: bool) {
        if let Some((end, src, reg)) = self.last_put
            && end == self.a.len()
            && !self.a.label_set.contains(&end)
            && reg == r
            && (r != 31 || sp)
            && self.host(r, sp).is_none()
        {
            // The value was just stored from `src`: reuse it instead of reloading.
            if dst != src || !w {
                self.a.mov_rr(w, dst, src);
            }
            return;
        }
        if r == 31 && !sp {
            self.a.mov_ri_keep_flags(dst, 0);
        } else if let Some(h) = self.host(r, sp) {
            self.a.mov_rr(w, dst, h);
        } else {
            self.note(r, false);
            self.a.mov_rm(w, dst, Mem::base(RBP, goff(r)));
        }
    }
    /// Write host `src` to guest register `r`; 32-bit writes zero-extend.
    fn put(&mut self, src: u8, r: u8, sp: bool, w: bool) {
        if r == 31 && !sp {
            return;
        }
        if let Some(h) = self.host(r, sp) {
            self.mark_dirty(r);
            self.a.mov_rr(w, h, src);
        } else {
            self.note(r, true);
            if !w {
                self.a.mov_rr(false, src, src);
            }
            self.a.mov_mr(true, Mem::base(RBP, goff(r)), src);
            self.last_put = Some((self.a.len(), src, r));
        }
    }
    /// A source operand for an ALU op (ZR materialised into `scratch`).
    fn operand(&mut self, r: u8, sp: bool, scratch: u8) -> Rm {
        if r == 31 && !sp {
            self.a.mov_ri_keep_flags(scratch, 0);
            Rm::Reg(scratch)
        } else if let Some(h) = self.host(r, sp) {
            Rm::Reg(h)
        } else {
            self.note(r, false);
            Rm::Mem(Mem::base(RBP, goff(r)))
        }
    }
    fn alu(&mut self, op: Alu, w: bool, dst: u8, src: Rm) {
        match src {
            Rm::Reg(s) => self.a.alu_rr(op, w, dst, s),
            Rm::Mem(m) => self.a.alu_rm(op, w, dst, m),
        }
    }
    fn set_pc(&mut self, pc: u64) {
        self.a.mov_ri_keep_flags(RAX, pc);
        self.a.mov_mr(true, Mem::base(RBP, OFF_PC), RAX);
    }
    fn exit(&mut self, why: u32) {
        self.a.byte(0xb8);
        self.a.u32(why);
        let at = self.a.jmp32();
        self.abs_jumps.push((at, Target::Exit));
    }
    fn exit_if_nonzero_eax(&mut self) {
        self.a.test_rr(false, RAX, RAX);
        let at = self.a.jcc32(cc::NE);
        self.abs_jumps.push((at, Target::Exit));
    }
    /// Store host EFLAGS (already in the inverted-carry convention) to State.
    fn save_flags(&mut self) {
        self.a.lahf();
        self.a.setcc(cc::O, RAX);
        // MOV [rbp+FLAGS], AX
        self.a.mov16_mr(Mem::base(RBP, OFF_FLAGS), RAX);
    }
    /// After a flag-producing x86 op: store if live-out, and mark EFLAGS live.
    fn flags_done(&mut self) {
        if let Some(need) = self.pending[self.cur] {
            self.deferred = true;
            self.pend_need = Some((self.cur, need));
        } else if self.store_flags {
            self.save_flags();
        }
        self.flags_live = true;
    }
    /// Make host EFLAGS hold guest NZCV (clobbers RAX).
    fn need_flags(&mut self, live: bool) {
        if !live {
            self.a.movzx16_rm(RAX, Rm::Mem(Mem::base(RBP, OFF_FLAGS)));
            self.a.bytes(&[0x04, 0x7f]); // ADD AL, 0x7F: OF = V
            self.a.sahf();
        }
    }
    /// Patchable direct exit to `target`.
    fn direct(&mut self, target: u64) {
        if target == self.pc_block()
            && let Some(head) = self.loop_head
        {
            // Self loop: block-local registers stay live.
            self.self_loop = true;
            self.last_loop = Some(self.cur);
            let at = self.a.jmp32();
            self.a.patch32(at, head);
            return;
        }
        self.flush_locals();
        self.a.align(4, 3);
        let field = self.a.jmp32();
        self.stubs.push((field, target, self.deferred, None, 0));
    }
    fn direct_cond(&mut self, c: u8, target: u64) {
        if target == self.pc_block()
            && !(self.deferred && self.reads_flags_entry)
            && let Some(head) = self.loop_head
        {
            self.self_loop = true;
            self.last_loop = Some(self.cur);
            let at = self.a.jcc32(c);
            self.a.patch32(at, head);
            return;
        }
        // Side exit: the write-back of block-local registers and any pending
        // NZCV live in the out-of-line stub, off the fall-through path.
        let mask = self.local_written & self.dirty;
        let field = self.a.jcc32(c);
        let vmask = self.vdirty;
        self.stubs
            .push((field, target, self.deferred, Some(mask), vmask));
    }
    /// Before a predicted call: write locals back, keep the shadow stack
    /// bounded (drop all frames when full), push the guest return PC.
    fn push_frame(&mut self) {
        self.flush_locals();
        self.a
            .alu_rm(Alu::Cmp, true, RSP, Mem::base(RBP, OFF_SHADOW_LIMIT));
        let ok = self.a.jcc8(cc::A);
        self.a.mov_rm(true, RSP, Mem::base(RBP, OFF_SHADOW_TOP));
        let here = self.a.len();
        self.a.patch8(ok, here);
        self.a.mov_ri_keep_flags(RCX, self.pc + 4);
        self.a.push(RCX);
    }
    /// At a return site: the callee may have changed any guest register.
    fn after_call(&mut self) {
        self.load_locals(true);
        self.flags_live = false;
        self.flushed = None;
        self.flushed_at = None;
    }
    fn pc_block(&self) -> u64 {
        self.block_pc
    }
    fn emit_stubs(&mut self) {
        // BLR thunks: the call pushed the host return address; look the
        // target (RAX) up and jump, or exit for the dispatcher.
        for field in std::mem::take(&mut self.thunks) {
            let here = self.a.len();
            self.a.patch32(field, here);
            self.indirect_jump_only();
        }
        for (field, target, deferred, flush, vmask) in std::mem::take(&mut self.stubs) {
            if let Some(mask) = flush {
                let here = self.a.len();
                self.a.patch32(field, here);
                for g in 0..31u8 {
                    let h = self.local[g as usize];
                    if h != 0xff && mask & (1 << g) != 0 {
                        self.a.mov_mr(true, Mem::base(RBP, goff(g)), h);
                    }
                }
                self.vstore_regs(vmask);
                if deferred {
                    self.save_flags();
                }
                self.a.align(4, 3);
                let link = self.a.jmp32();
                let here = self.a.len();
                self.a.patch32(link, here);
                self.set_pc(target);
                if self.opts.chain {
                    self.a.bytes(&[0x48, 0xb8]);
                    self.self_addrs.push(self.a.len());
                    self.a.u64(link as u64);
                    self.a.mov_mr(true, Mem::base(RBP, OFF_EXIT_INFO), RAX);
                    self.a.mov_mi32(true, Mem::base(RBP, OFF_SCRATCH), 0);
                    self.exit(reason::LINK);
                } else {
                    self.exit(reason::NEXT);
                }
                continue;
            }
            let mut save_jump = None;
            if deferred && self.opts.chain {
                // Save stub: store the deferred NZCV, then (once linked) jump
                // to a successor that reads flags at entry.
                self.a.align(4, 0); // save_flags is 11 bytes: the JMP rel32 field lands 4-aligned
                let save = self.a.len();
                self.save_flags();
                let j = self.a.jmp32();
                save_jump = Some((save, j));
            }
            let here = self.a.len();
            self.a.patch32(field, here);
            if let Some((_, j)) = save_jump {
                self.a.patch32(j, here);
            }
            if deferred {
                self.save_flags();
            }
            self.set_pc(target);
            if self.opts.chain {
                // MOV RAX, imm64 (patched to the RX address of `field`).
                self.a.bytes(&[0x48, 0xb8]);
                self.self_addrs.push(self.a.len());
                self.a.u64(field as u64);
                self.a.mov_mr(true, Mem::base(RBP, OFF_EXIT_INFO), RAX);
                match save_jump {
                    Some((save, j)) => {
                        for (slot, v) in [(0, j), (1, save)] {
                            self.a.bytes(&[0x48, 0xb8]);
                            self.self_addrs.push(self.a.len());
                            self.a.u64(v as u64);
                            self.a
                                .mov_mr(true, Mem::base(RBP, OFF_SCRATCH + 8 * slot), RAX);
                        }
                    }
                    None => self.a.mov_mi32(true, Mem::base(RBP, OFF_SCRATCH), 0),
                }
                self.exit(reason::LINK);
            } else {
                self.exit(reason::NEXT);
            }
        }
    }
    /// Indirect branch to RAX without writing locals back (already done).
    fn indirect_jump_only(&mut self) {
        let saved = self.local;
        self.local = [0xff; 32];
        self.indirect();
        self.local = saved;
    }
    /// Indirect branch to the guest address in RAX.
    fn indirect(&mut self) {
        self.flush_locals();
        if self.opts.chain {
            self.a.mov_rr(false, RDX, RAX);
            self.a.shift_ri(Shift::Shr, false, RDX, 2);
            self.a
                .alu_ri(Alu::And, false, RDX, (super::IBTC_ENTRIES - 1) as i32);
            self.a.shift_ri(Shift::Shl, false, RDX, 4);
            self.a.alu_rm(Alu::Add, true, RDX, Mem::base(RBP, OFF_IBTC));
            self.a.alu_rm(Alu::Cmp, true, RAX, Mem::base(RDX, 0));
            let miss = self.a.jcc8(cc::NE);
            self.a.jmp_m(Mem::base(RDX, 8));
            let here = self.a.len();
            self.a.patch8(miss, here);
            self.a.mov_mr(true, Mem::base(RBP, OFF_PC), RAX);
            self.exit(reason::INDIRECT);
        } else {
            self.a.mov_mr(true, Mem::base(RBP, OFF_PC), RAX);
            self.exit(reason::NEXT);
        }
    }
    /// Run this instruction in the helper interpreter.
    fn helper(&mut self) {
        self.flush_locals();
        store_mapped(&mut self.a, self.identity);
        self.a.mov_rr(true, x86::RDI, RBP);
        self.a.mov_ri(x86::RSI, u64::from(self.word));
        self.a.mov_ri(RDX, self.pc);
        // MOV RAX, imm64 always (a stored translation patches the address)
        self.a.bytes(&[0x48, 0xb8]);
        self.helper_sites.push(self.a.len());
        self.a.u64(interp::xjit_helper as *const () as u64);
        self.a.call_r(RAX);
        load_mapped(&mut self.a, self.identity);
        self.load_locals(true);
        self.exit_if_nonzero_eax();
        self.flags_live = false;
    }
    /// Guest memory operand for host register `addr` (+disp).
    fn gmem(&self, addr: u8, disp: i32) -> Mem {
        if self.identity {
            Mem::base(addr, disp)
        } else {
            Mem::indexed(R15, addr, 1, disp)
        }
    }
    /// Base register of a guest address in a host register (no copy if mapped).
    fn base_reg(&mut self, rn: u8, scratch: u8) -> u8 {
        if let Some(h) = self.host(rn, true) {
            h
        } else {
            self.note(rn, false);
            self.a.mov_rm(true, scratch, Mem::base(RBP, goff(rn)));
            scratch
        }
    }

    // ---------- dispatch ----------
    /// Translate one instruction; true if it ended the block.
    fn insn(&mut self, w: u32) -> bool {
        self.vaware = false;
        self.vno = false;
        if self.vreload_pending != 0 {
            let m = std::mem::take(&mut self.vreload_pending);
            self.vload_regs(m);
        }
        self.vstored = 0;
        let resident = v_resident_class(w);
        let raw_v = touches_v(w) && !resident;
        let fields = if raw_v { v_fields(w) } else { 0 };
        if raw_v {
            // State must be current for the V registers this code reads
            // there; their xmm copies are reloaded after it
            let d = self.vdirty & fields;
            self.vstore_regs(d);
            self.vdirty &= !fields;
        }
        VREG_RESIDENT.with(|c| c.set(resident));
        let ended = self.insn_inner(w);
        VREG_RESIDENT.with(|c| c.set(false));
        if raw_v {
            self.vreload_pending = fields & !self.vstored;
        }
        if !self.vaware || self.vno {
            self.vc = [0xff; 32];
        }
        ended
    }
    fn insn_inner(&mut self, w: u32) -> bool {
        if let Some((at, need)) = self.pend_need
            && self.cur > at + 1
        {
            // Past the b.cond: EFLAGS still hold NZCV (jcc and moves keep them).
            if need {
                self.save_flags();
            }
            self.pend_need = None;
            self.deferred = false;
        }
        let live = self.flags_live;
        self.flags_live = false;
        if self.opts.interp_all && !ends_block(w) {
            self.helper();
            return false;
        }
        if !ends_block(w) && helper_class(w) & helper_classes() != 0 && in_helper_range(self.pc) {
            // Diagnostic: SABLE_XJIT_HELPER_CLASSES routes classes to the helper.
            self.helper();
            return false;
        }
        let op0 = (w >> 25) & 0xf;
        match op0 {
            0b1000 | 0b1001 => self.dp_imm(w),
            0b1010 | 0b1011 => return self.branch_sys(w, live),
            0b0101 | 0b1101 => self.dp_reg(w, live),
            0b0100 | 0b0110 | 0b1100 | 0b1110 => {
                self.load_store(w);
                // A memory access can fault and be redone by the tagged-pointer
                // retry, which writes State but not scratch registers: the
                // next instruction must not reuse a scratch copy.
                self.last_put = None;
            }
            _ => self.simd_fp(w, live),
        }
        false
    }

    // ---------- data processing: immediate ----------
    fn dp_imm(&mut self, w: u32) {
        let sf = w >> 31 != 0;
        let rd = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        match (w >> 23) & 7 {
            0 | 1 => {
                // ADR / ADRP
                let imm = sext((((w >> 5) & 0x7ffff) << 2 | ((w >> 29) & 3)) as u64, 21);
                let value = if w >> 31 != 0 {
                    (self.pc & !0xfff).wrapping_add((imm << 12) as u64)
                } else {
                    self.pc.wrapping_add(imm as u64)
                };
                if let Some(h) = self.host(rd, false) {
                    self.mark_dirty(rd);
                    self.a.mov_ri_keep_flags(h, value);
                } else {
                    self.a.mov_ri_keep_flags(RAX, value);
                    self.put(RAX, rd, false, true);
                }
            }
            2 => {
                // ADD/SUB immediate
                let sub = w & (1 << 30) != 0;
                let s = w & (1 << 29) != 0;
                let imm = (((w >> 10) & 0xfff) << if w & (1 << 22) != 0 { 12 } else { 0 }) as i32;
                let op = if sub { Alu::Sub } else { Alu::Add };
                if !s
                    && rd == rn
                    && let Some(h) = self.host(rd, true)
                {
                    self.mark_dirty(rd);
                    if imm != 0 {
                        self.a.alu_ri(op, sf, h, imm);
                    } else if !sf {
                        self.a.mov_rr(false, h, h);
                    }
                    return;
                }
                if !s && imm == 0 {
                    // MOV to/from SP
                    if let Some(hd) = self.host(rd, true) {
                        self.mark_dirty(rd);
                        self.get(hd, rn, true, sf);
                    } else {
                        self.get(RAX, rn, true, sf);
                        self.put(RAX, rd, true, sf);
                    }
                    return;
                }
                if s && sub && rd == 31 {
                    // CMP #imm in place.
                    if let Some(hn) = self.host(rn, true) {
                        self.a.alu_ri(Alu::Cmp, sf, hn, imm);
                    } else {
                        self.note(rn, false);
                        self.a
                            .alu_rmi(Alu::Cmp, sf, Rm::Mem(Mem::base(RBP, goff(rn))), imm);
                    }
                    self.flags_done();
                    return;
                }
                if !s && let (Some(hd), Some(hn)) = (self.host(rd, true), self.host(rn, true)) {
                    self.mark_dirty(rd);
                    let disp = if sub { -imm } else { imm };
                    self.a.lea(sf, hd, Mem::base(hn, disp));
                    return;
                }
                self.get(RAX, rn, true, sf);
                if !s && let Some(hd) = self.host(rd, true) {
                    self.mark_dirty(rd);
                    // LEA keeps it to one instruction and doesn't touch flags.
                    let disp = if sub { -imm } else { imm };
                    self.a.lea(sf, hd, Mem::base(RAX, disp));
                    return;
                }
                self.a.alu_ri(op, sf, RAX, imm);
                if s && !sub {
                    self.a.cmc();
                }
                self.put(RAX, rd, !s, sf);
                if s {
                    self.flags_done();
                }
            }
            3 => self.helper(), // ADDG/SUBG (MTE)
            4 => {
                // logical immediate
                let opc = (w >> 29) & 3;
                let Some(imm) = bit_mask((w >> 22) & 1, (w >> 10) & 63, (w >> 16) & 63, sf) else {
                    self.helper();
                    return;
                };
                self.get(RAX, rn, false, sf);
                let op = match opc {
                    0 | 3 => Alu::And,
                    1 => Alu::Or,
                    _ => Alu::Xor,
                };
                let fits = if sf {
                    (imm as i64) >= i32::MIN as i64 && (imm as i64) <= i32::MAX as i64
                } else {
                    true
                };
                if fits {
                    self.a.alu_ri(op, sf, RAX, imm as u32 as i32);
                } else {
                    self.a.mov_ri(RCX, imm);
                    self.a.alu_rr(op, sf, RAX, RCX);
                }
                if opc == 3 {
                    self.a.stc();
                }
                self.put(RAX, rd, opc != 3, sf);
                if opc == 3 {
                    self.flags_done();
                }
            }
            5 => {
                // MOVN / MOVZ / MOVK
                let opc = (w >> 29) & 3;
                let hw = (w >> 21) & 3;
                let imm = u64::from((w >> 5) & 0xffff) << (hw * 16);
                match opc {
                    0 | 2 => {
                        let mut v = if opc == 0 { !imm } else { imm };
                        if !sf {
                            v &= 0xffff_ffff;
                        }
                        if let Some(h) = self.host(rd, false) {
                            self.mark_dirty(rd);
                            self.a.mov_ri_keep_flags(h, v);
                        } else if rd != 31 {
                            self.note(rd, true);
                            if (v as i64) >= i32::MIN as i64 && (v as i64) <= i32::MAX as i64 {
                                self.a.mov_mi32(true, Mem::base(RBP, goff(rd)), v as i32);
                            } else {
                                self.a.mov_ri_keep_flags(RAX, v);
                                self.put(RAX, rd, false, true);
                            }
                        }
                    }
                    3 => {
                        if rd == 31 {
                            return;
                        }
                        if self.host(rd, false).is_none() {
                            // MOVK reads and writes rd.
                            self.note(rd, false);
                            self.note(rd, true);
                            // 16-bit store into the in-memory register.
                            self.a.mov_ri_keep_flags(RAX, (w >> 5) as u64 & 0xffff);
                            self.a
                                .mov16_mr(Mem::base(RBP, goff(rd) + (hw * 2) as i32), RAX);
                            if !sf {
                                self.a.mov_mi32(false, Mem::base(RBP, goff(rd) + 4), 0);
                            }
                            return;
                        }
                        self.get(RAX, rd, false, sf);
                        self.a.mov_ri(RCX, !(0xffffu64 << (hw * 16)));
                        self.a.alu_rr(Alu::And, sf, RAX, RCX);
                        if imm != 0 {
                            self.a.mov_ri(RCX, imm);
                            self.a.alu_rr(Alu::Or, sf, RAX, RCX);
                        }
                        self.put(RAX, rd, false, sf);
                    }
                    _ => self.helper(),
                }
            }
            6 => self.bitfield(w),
            _ => {
                // EXTR
                if (w >> 29) & 3 != 0 || ((w >> 22) & 1 != 0) != sf || (w >> 21) & 1 != 0 {
                    self.helper();
                    return;
                }
                let rm = ((w >> 16) & 31) as u8;
                let lsb = ((w >> 10) & 63) as u8;
                if !sf && lsb >= 32 {
                    self.helper();
                    return;
                }
                self.get(RAX, rm, false, sf);
                if lsb != 0 {
                    self.get(RCX, rn, false, sf);
                    self.a.shrd_ri(sf, RAX, RCX, lsb);
                }
                self.put(RAX, rd, false, sf);
            }
        }
    }

    fn bitfield(&mut self, w: u32) {
        let sf = w >> 31 != 0;
        let opc = (w >> 29) & 3;
        let n = (w >> 22) & 1;
        let immr = (w >> 16) & 63;
        let imms = (w >> 10) & 63;
        let rd = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let width = if sf { 64u32 } else { 32 };
        if opc == 3 || (n != 0) != sf || (!sf && (immr >= 32 || imms >= 32)) {
            self.helper();
            return;
        }
        // (source lsb, field width, destination lsb)
        let (src_lsb, len, dst_lsb) = if imms >= immr {
            (immr, imms - immr + 1, 0)
        } else {
            (0, imms + 1, width - immr)
        };
        match opc {
            0 | 2 => {
                let signed = opc == 0;
                self.get(RAX, rn, false, sf);
                // Extract the field to the top, then shift it down into place.
                let up = (width - (src_lsb + len)) as u8;
                let down = (width - len - dst_lsb) as u8;
                if signed && dst_lsb == 0 && src_lsb == 0 && len == 8 {
                    self.a.movsx8_rm(sf, RAX, Rm::Reg(RAX));
                } else if signed && dst_lsb == 0 && src_lsb == 0 && len == 16 {
                    self.a.movsx16_rm(sf, RAX, Rm::Reg(RAX));
                } else if signed && sf && dst_lsb == 0 && src_lsb == 0 && len == 32 {
                    self.a.movsxd_rm(RAX, Rm::Reg(RAX));
                } else if !signed && dst_lsb == 0 && src_lsb == 0 && len == 8 {
                    self.a.movzx8_rm(RAX, Rm::Reg(RAX));
                } else if !signed && dst_lsb == 0 && src_lsb == 0 && len == 16 {
                    self.a.movzx16_rm(RAX, Rm::Reg(RAX));
                } else {
                    self.a.shift_ri(Shift::Shl, sf, RAX, up);
                    let op = if signed { Shift::Sar } else { Shift::Shr };
                    self.a.shift_ri(op, sf, RAX, down);
                    if signed && dst_lsb != 0 {
                        // SBFIZ: bits below dst_lsb are zero (SAR may have shifted ones in? no: SAR
                        // only fills the top; the low bits come from the shifted field and are
                        // zero because `up` moved zeros in from the right).
                    }
                }
                self.put(RAX, rd, false, sf);
            }
            _ => {
                // BFM: insert `len` bits from src[src_lsb..] at dst[dst_lsb..].
                let mask = if len == 64 {
                    u64::MAX
                } else {
                    ((1u64 << len) - 1) << dst_lsb
                };
                self.get(RCX, rn, false, true);
                if src_lsb != 0 {
                    self.a.shift_ri(Shift::Shr, true, RCX, src_lsb as u8);
                }
                if dst_lsb != 0 {
                    self.a.shift_ri(Shift::Shl, true, RCX, dst_lsb as u8);
                }
                self.a.mov_ri(RDX, mask);
                self.a.alu_rr(Alu::And, true, RCX, RDX);
                self.a.not(true, RDX);
                self.get(RAX, rd, false, true);
                self.a.alu_rr(Alu::And, true, RAX, RDX);
                self.a.alu_rr(Alu::Or, true, RAX, RCX);
                self.put(RAX, rd, false, sf);
            }
        }
    }

    // ---------- data processing: register ----------
    fn shifted(&mut self, dst: u8, rm: u8, shift: u32, amount: u8, sf: bool) {
        self.get(dst, rm, false, sf);
        let op = match shift {
            0 => Shift::Shl,
            1 => Shift::Shr,
            2 => Shift::Sar,
            _ => Shift::Ror,
        };
        self.a.shift_ri(op, sf, dst, amount);
    }

    fn dp_reg(&mut self, w: u32, live: bool) {
        let sf = w >> 31 != 0;
        let rd = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let rm = ((w >> 16) & 31) as u8;
        if w & 0x1f00_0000 == 0x0a00_0000 {
            // logical, shifted register
            let opc = (w >> 29) & 3;
            let invert = w & (1 << 21) != 0;
            let shift = (w >> 22) & 3;
            let amount = ((w >> 10) & 63) as u8;
            if !sf && amount >= 32 {
                self.helper();
                return;
            }
            if opc == 1 && !invert && amount == 0 && rn == 31 {
                // MOV
                if let Some(hd) = self.host(rd, false) {
                    self.mark_dirty(rd);
                    self.get(hd, rm, false, sf);
                } else {
                    self.get(RAX, rm, false, sf);
                    self.put(RAX, rd, false, sf);
                }
                self.flags_live = live;
                return;
            }
            let op = match opc {
                0 | 3 => Alu::And,
                1 => Alu::Or,
                _ => Alu::Xor,
            };
            self.get(RAX, rn, false, sf);
            if amount == 0 && !invert {
                let src = self.operand(rm, false, RCX);
                self.alu(op, sf, RAX, src);
            } else {
                self.shifted(RCX, rm, shift, amount, sf);
                if invert {
                    self.a.not(sf, RCX);
                }
                self.a.alu_rr(op, sf, RAX, RCX);
            }
            if opc == 3 {
                self.a.stc();
            }
            self.put(RAX, rd, false, sf);
            if opc == 3 {
                self.flags_done();
            }
            return;
        }
        if w & 0x1f20_0000 == 0x0b00_0000 {
            // add/sub shifted register
            let sub = w & (1 << 30) != 0;
            let s = w & (1 << 29) != 0;
            let shift = (w >> 22) & 3;
            let amount = ((w >> 10) & 63) as u8;
            if shift == 3 || (!sf && amount >= 32) {
                self.helper();
                return;
            }
            let op = if sub { Alu::Sub } else { Alu::Add };
            if !s
                && amount == 0
                && rd == rn
                && let Some(hd) = self.host(rd, false)
            {
                self.mark_dirty(rd);
                let src = self.operand(rm, false, RCX);
                self.alu(op, sf, hd, src);
                return;
            }
            let (hd, hn, hm) = (
                self.host(rd, false),
                self.host(rn, false),
                self.host(rm, false),
            );
            if !s && let (Some(hd), Some(hn)) = (hd, hn) {
                if !sub
                    && shift == 0
                    && amount <= 3
                    && let Some(hm) = hm
                {
                    // ADD Xd, Xn, Xm{, LSL #0-3} -> LEA
                    self.mark_dirty(rd);
                    self.a.lea(sf, hd, Mem::indexed(hn, hm, 1 << amount, 0));
                    return;
                }
                if sub && amount == 0 && rd != rm {
                    self.mark_dirty(rd);
                    self.a.mov_rr(sf, hd, hn);
                    let src = self.operand(rm, false, RCX);
                    self.alu(Alu::Sub, sf, hd, src);
                    return;
                }
            }
            if s && sub && rd == 31 && amount == 0 {
                // CMP: compare in place, no copy.
                if let Some(hn) = hn {
                    let src = self.operand(rm, false, RCX);
                    self.alu(Alu::Cmp, sf, hn, src);
                    self.flags_done();
                    return;
                }
                if let Some(hm) = hm
                    && rn != 31
                {
                    self.note(rn, false);
                    self.a.alu_mr(Alu::Cmp, sf, Mem::base(RBP, goff(rn)), hm);
                    self.flags_done();
                    return;
                }
            }
            self.get(RAX, rn, false, sf);
            if amount == 0 {
                let src = self.operand(rm, false, RCX);
                self.alu(op, sf, RAX, src);
            } else {
                self.shifted(RCX, rm, shift, amount, sf);
                self.a.alu_rr(op, sf, RAX, RCX);
            }
            if s && !sub {
                self.a.cmc();
            }
            self.put(RAX, rd, false, sf);
            if s {
                self.flags_done();
            }
            return;
        }
        if w & 0x1f20_0000 == 0x0b20_0000 {
            // add/sub extended register
            let sub = w & (1 << 30) != 0;
            let s = w & (1 << 29) != 0;
            let option = (w >> 13) & 7;
            let amount = ((w >> 10) & 7) as u8;
            if (w >> 22) & 3 != 0 || amount > 4 {
                self.helper();
                return;
            }
            self.get(RCX, rm, false, true);
            self.extend(RCX, option);
            self.a.shift_ri(Shift::Shl, true, RCX, amount);
            self.get(RAX, rn, true, sf);
            let op = if sub { Alu::Sub } else { Alu::Add };
            self.a.alu_rr(op, sf, RAX, RCX);
            if s && !sub {
                self.a.cmc();
            }
            self.put(RAX, rd, !s, sf);
            if s {
                self.flags_done();
            }
            return;
        }
        if w & 0x1fe0_0000 == 0x1a00_0000 {
            // ADC/SBC(S)
            if (w >> 10) & 63 != 0 {
                self.helper(); // RMIF/SETF
                return;
            }
            let sub = w & (1 << 30) != 0;
            let s = w & (1 << 29) != 0;
            self.need_flags(live);
            self.get(RAX, rn, false, sf);
            let src = self.operand(rm, false, RCX);
            if sub {
                self.alu(Alu::Sbb, sf, RAX, src);
            } else {
                self.a.cmc();
                self.alu(Alu::Adc, sf, RAX, src);
                if s {
                    self.a.cmc();
                }
            }
            self.put(RAX, rd, false, sf);
            if s {
                self.flags_done();
            }
            return;
        }
        if w & 0x1fe0_0000 == 0x1a40_0000 {
            // CCMN/CCMP
            if w & (1 << 29) == 0 || w & (1 << 10) != 0 || w & (1 << 4) != 0 {
                self.helper();
                return;
            }
            let sub = w & (1 << 30) != 0;
            let imm = w & (1 << 11) != 0;
            let cond = (w >> 12) & 15;
            let nzcv = u64::from(w & 15) << 28;
            if !self.store_flags {
                // Result is dead in this block.
                return;
            }
            let Some(c) = x86_cond(cond) else {
                // AL/NV: always compare.
                self.compare(sf, sub, rn, rm, imm);
                self.flags_done();
                return;
            };
            self.need_flags(live);
            let skip = self.a.jcc32(c ^ 1);
            self.compare(sf, sub, rn, rm, imm);
            self.save_flags();
            let done = self.a.jmp32();
            let else_at = self.a.len();
            self.a.patch32(skip, else_at);
            let image = super::flags_from_nzcv(nzcv) as u16;
            self.a.mov16_mi(Mem::base(RBP, OFF_FLAGS), image);
            let end = self.a.len();
            self.a.patch32(done, end);
            return;
        }
        if w & 0x1fe0_0000 == 0x1a80_0000 {
            // CSEL/CSINC/CSINV/CSNEG
            let op = ((w >> 30) & 1) << 1 | ((w >> 10) & 1);
            if w & (1 << 29) != 0 || (w >> 11) & 1 != 0 {
                self.helper();
                return;
            }
            let cond = (w >> 12) & 15;
            if op == 0
                && rd != rm
                && let (Some(hd), Some(hm), Some(c)) =
                    (self.host(rd, false), self.host(rm, false), x86_cond(cond))
            {
                // CSEL: Xd = Xn, then CMOV(!cond) Xd = Xm.
                self.mark_dirty(rd);
                self.get(hd, rn, false, sf);
                self.need_flags(live);
                self.a.cmov(c ^ 1, sf, hd, hm);
                if !sf {
                    self.a.mov_rr(false, hd, hd);
                }
                self.flags_live = true;
                return;
            }
            self.get(RCX, rm, false, sf);
            let mut clobbered = false;
            match op {
                1 => self.a.lea(sf, RCX, Mem::base(RCX, 1)),
                2 => self.a.not(sf, RCX),
                3 => {
                    self.a.neg(sf, RCX);
                    clobbered = true;
                }
                _ => {}
            }
            self.get(RDX, rn, false, sf);
            if let Some(c) = x86_cond(cond) {
                self.need_flags(live && !clobbered);
                self.a.cmov(c ^ 1, sf, RDX, RCX);
                self.flags_live = true;
            }
            self.put(RDX, rd, false, sf);
            return;
        }
        if w & 0x5fe0_0000 == 0x1ac0_0000 {
            self.dp2(w);
            return;
        }
        if w & 0x5fe0_0000 == 0x5ac0_0000 {
            self.dp1(w);
            return;
        }
        if w & 0x1f00_0000 == 0x1b00_0000 {
            self.dp3(w);
            return;
        }
        self.helper();
    }

    fn extend(&mut self, r: u8, option: u32) {
        match option {
            0 => self.a.movzx8_rm(r, Rm::Reg(r)),
            1 => self.a.movzx16_rm(r, Rm::Reg(r)),
            2 => self.a.mov_rr(false, r, r),
            4 => self.a.movsx8_rm(true, r, Rm::Reg(r)),
            5 => self.a.movsx16_rm(true, r, Rm::Reg(r)),
            6 => self.a.movsxd_rm(r, Rm::Reg(r)),
            _ => {}
        }
    }

    /// Flags for CMP/CMN rn, (rm | #imm5) in the inverted-carry image.
    fn compare(&mut self, sf: bool, sub: bool, rn: u8, rm: u8, imm: bool) {
        self.get(RAX, rn, false, sf);
        if imm {
            self.a.alu_ri(
                if sub { Alu::Cmp } else { Alu::Add },
                sf,
                RAX,
                i32::from(rm),
            );
        } else {
            let src = self.operand(rm, false, RCX);
            self.alu(if sub { Alu::Cmp } else { Alu::Add }, sf, RAX, src);
        }
        if !sub {
            self.a.cmc();
        }
    }

    fn dp2(&mut self, w: u32) {
        let sf = w >> 31 != 0;
        let rd = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let rm = ((w >> 16) & 31) as u8;
        let opcode = (w >> 10) & 63;
        if w & (1 << 29) != 0 {
            self.helper();
            return;
        }
        match opcode {
            2 | 3 => {
                // UDIV / SDIV
                let signed = opcode == 3;
                self.get(RCX, rm, false, sf);
                self.get(RAX, rn, false, sf);
                self.a.test_rr(sf, RCX, RCX);
                let zero = self.a.jcc8(cc::E);
                let mut minus_one = None;
                if signed {
                    self.a.alu_ri(Alu::Cmp, sf, RCX, -1);
                    minus_one = Some(self.a.jcc8(cc::E));
                    self.a.cqo(sf);
                    if !sf {
                        // CDQ is the 32-bit form of CQO (0x99 without REX.W).
                    }
                    self.a.idiv_r(sf, RCX);
                } else {
                    self.a.alu_rr(Alu::Xor, false, RDX, RDX);
                    self.a.div_r(sf, RCX);
                }
                let done = self.a.jmp8();
                if let Some(m1) = minus_one {
                    let here = self.a.len();
                    self.a.patch8(m1, here);
                    self.a.neg(sf, RAX);
                    let done2 = self.a.jmp8();
                    let here = self.a.len();
                    self.a.patch8(zero, here);
                    self.a.alu_rr(Alu::Xor, false, RAX, RAX);
                    let end = self.a.len();
                    self.a.patch8(done, end);
                    self.a.patch8(done2, end);
                } else {
                    let here = self.a.len();
                    self.a.patch8(zero, here);
                    self.a.alu_rr(Alu::Xor, false, RAX, RAX);
                    let end = self.a.len();
                    self.a.patch8(done, end);
                }
                self.put(RAX, rd, false, sf);
            }
            8..=11 => {
                // LSLV / LSRV / ASRV / RORV
                self.get(RCX, rm, false, false);
                self.get(RAX, rn, false, sf);
                let op = [Shift::Shl, Shift::Shr, Shift::Sar, Shift::Ror][(opcode - 8) as usize];
                self.a.shift_rcl(op, sf, RAX);
                self.put(RAX, rd, false, sf);
            }
            _ => self.helper(), // CRC32, PACGA, SUBP, IRG, GMI, smax/smin...
        }
    }

    fn dp1(&mut self, w: u32) {
        let sf = w >> 31 != 0;
        let rd = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let opcode = (w >> 10) & 63;
        if (w >> 16) & 31 != 0 || w & (1 << 29) != 0 {
            self.helper(); // PAC (opcode2 = 1) and others
            return;
        }
        match (opcode, sf) {
            (1, false) => {
                // REV16 (32-bit): bswap then rotate by 16.
                self.get(RAX, rn, false, false);
                self.a.bswap(false, RAX);
                self.a.shift_ri(Shift::Ror, false, RAX, 16);
                self.put(RAX, rd, false, false);
            }
            (1, true) => self.rev16_fix(rn, rd),
            (0, _) => {
                // RBIT: byte swap, then swap nibbles, bit pairs and bits.
                self.get(RAX, rn, false, sf);
                self.a.bswap(sf, RAX);
                for (shift, mask) in [
                    (4u8, 0x0f0f_0f0f_0f0f_0f0fu64),
                    (2, 0x3333_3333_3333_3333),
                    (1, 0x5555_5555_5555_5555),
                ] {
                    self.a.mov_ri(RDX, mask);
                    self.a.mov_rr(sf, RCX, RAX);
                    self.a.shift_ri(Shift::Shr, sf, RCX, shift);
                    self.a.alu_rr(Alu::And, sf, RCX, RDX);
                    self.a.alu_rr(Alu::And, sf, RAX, RDX);
                    self.a.shift_ri(Shift::Shl, sf, RAX, shift);
                    self.a.alu_rr(Alu::Or, sf, RAX, RCX);
                }
                self.put(RAX, rd, false, sf);
            }
            (2, false) | (3, true) => {
                // REV (32 or 64)
                self.get(RAX, rn, false, sf);
                self.a.bswap(sf, RAX);
                self.put(RAX, rd, false, sf);
            }
            (2, true) => {
                // REV32: bswap each 32-bit half.
                self.get(RAX, rn, false, true);
                self.a.bswap(true, RAX);
                self.a.shift_ri(Shift::Ror, true, RAX, 32);
                self.put(RAX, rd, false, true);
            }
            (4, _) => {
                // CLZ
                self.get(RCX, rn, false, sf);
                self.a.mov_ri(RAX, u64::MAX);
                self.a.bsr(sf, RCX, RCX);
                self.a.cmov(cc::E, true, RCX, RAX);
                self.a.mov_ri(RAX, if sf { 63 } else { 31 });
                self.a.alu_rr(Alu::Sub, sf, RAX, RCX);
                self.put(RAX, rd, false, sf);
            }
            (5, _) => {
                // CLS = CLZ((x ^ (x << 1)) | 1)
                self.get(RCX, rn, false, sf);
                self.a.lea(sf, RDX, Mem::indexed(RCX, RCX, 1, 0));
                self.a.alu_rr(Alu::Xor, sf, RCX, RDX);
                self.a.alu_ri(Alu::Or, sf, RCX, 1);
                self.a.bsr(sf, RCX, RCX);
                self.a.mov_ri(RAX, if sf { 63 } else { 31 });
                self.a.alu_rr(Alu::Sub, sf, RAX, RCX);
                self.put(RAX, rd, false, sf);
            }
            _ => self.helper(),
        }
    }

    /// 64-bit REV16 via masks (overwrites rd).
    fn rev16_fix(&mut self, rn: u8, rd: u8) {
        self.get(RAX, rn, false, true);
        self.a.mov_rr(true, RCX, RAX);
        self.a.shift_ri(Shift::Shr, true, RAX, 8);
        self.a.shift_ri(Shift::Shl, true, RCX, 8);
        self.a.mov_ri(RDX, 0x00ff_00ff_00ff_00ff);
        self.a.alu_rr(Alu::And, true, RAX, RDX);
        self.a.not(true, RDX);
        self.a.alu_rr(Alu::And, true, RCX, RDX);
        self.a.alu_rr(Alu::Or, true, RAX, RCX);
        self.put(RAX, rd, false, true);
    }

    fn dp3(&mut self, w: u32) {
        let sf = w >> 31 != 0;
        let rd = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let rm = ((w >> 16) & 31) as u8;
        let ra = ((w >> 10) & 31) as u8;
        let o0 = w & (1 << 15) != 0;
        let op31 = (w >> 21) & 7;
        if (w >> 29) & 3 != 0 {
            self.helper();
            return;
        }
        match (op31, sf) {
            (0, _) => {
                // MADD/MSUB
                self.get(RCX, rn, false, sf);
                let src = self.operand(rm, false, RDX);
                match src {
                    Rm::Reg(r) => self.a.imul_rr(sf, RCX, r),
                    Rm::Mem(m) => {
                        self.a.mov_rm(sf, RDX, m);
                        self.a.imul_rr(sf, RCX, RDX);
                    }
                }
                self.get(RAX, ra, false, sf);
                self.a
                    .alu_rr(if o0 { Alu::Sub } else { Alu::Add }, sf, RAX, RCX);
                self.put(RAX, rd, false, sf);
            }
            (1, true) | (5, true) => {
                // SMADDL/SMSUBL, UMADDL/UMSUBL
                let signed = op31 == 1;
                self.get(RCX, rn, false, false);
                self.get(RDX, rm, false, false);
                if signed {
                    self.a.movsxd_rm(RCX, Rm::Reg(RCX));
                    self.a.movsxd_rm(RDX, Rm::Reg(RDX));
                }
                self.a.imul_rr(true, RCX, RDX);
                self.get(RAX, ra, false, true);
                self.a
                    .alu_rr(if o0 { Alu::Sub } else { Alu::Add }, true, RAX, RCX);
                self.put(RAX, rd, false, true);
            }
            (2, true) | (6, true) if !o0 => {
                // SMULH / UMULH
                self.get(RAX, rn, false, true);
                self.get(RCX, rm, false, true);
                if op31 == 2 {
                    self.a.imul1_r(true, RCX);
                } else {
                    self.a.mul_r(true, RCX);
                }
                self.put(RDX, rd, false, true);
            }
            _ => self.helper(),
        }
    }

    // ---------- branches, exceptions, system ----------
    fn branch_sys(&mut self, w: u32, live: bool) -> bool {
        if w & 0x7c00_0000 == 0x1400_0000 {
            let target = self
                .pc
                .wrapping_add((sext(u64::from(w & 0x03ff_ffff), 26) << 2) as u64);
            if w >> 31 != 0 {
                self.a.mov_ri_keep_flags(RAX, self.pc + 4);
                self.put(RAX, 30, false, true);
                if !self.opts.count && self.opts.ras {
                    // Predicted call: the block continues at the return site.
                    self.push_frame();
                    self.a.align(4, 3);
                    self.a.byte(0xe8);
                    let field = self.a.len();
                    self.a.u32(0);
                    self.stubs.push((field, target, false, None, 0));
                    self.after_call();
                    return false;
                }
            }
            self.direct(target);
            return true;
        }
        if w & 0x7e00_0000 == 0x3400_0000 {
            // CBZ/CBNZ
            let sf = w >> 31 != 0;
            let rt = (w & 31) as u8;
            let target = self
                .pc
                .wrapping_add((sext(u64::from((w >> 5) & 0x7ffff), 19) << 2) as u64);
            if let Some(h) = self.host(rt, false) {
                self.a.test_rr(sf, h, h);
            } else if rt == 31 {
                self.a.alu_rr(Alu::Xor, false, RAX, RAX);
            } else {
                self.note(rt, false);
                self.a
                    .alu_rmi(Alu::Cmp, sf, Rm::Mem(Mem::base(RBP, goff(rt))), 0);
            }
            let nonzero = w & (1 << 24) != 0;
            self.direct_cond(if nonzero { cc::NE } else { cc::E }, target);
            if !self.opts.count {
                return false; // superblock: continue on the fall-through path
            }
            self.direct(self.pc + 4);
            return true;
        }
        if w & 0x7e00_0000 == 0x3600_0000 {
            // TBZ/TBNZ
            let rt = (w & 31) as u8;
            let bit = (((w >> 31) << 5) | ((w >> 19) & 31)) as u8;
            let target = self
                .pc
                .wrapping_add((sext(u64::from((w >> 5) & 0x3fff), 14) << 2) as u64);
            let r = if let Some(h) = self.host(rt, false) {
                h
            } else {
                self.get(RAX, rt, false, true);
                RAX
            };
            self.a.bt_ri(true, r, bit);
            let nonzero = w & (1 << 24) != 0;
            self.direct_cond(if nonzero { cc::B } else { cc::AE }, target);
            if !self.opts.count {
                return false;
            }
            self.direct(self.pc + 4);
            return true;
        }
        if w & 0xff00_0000 == 0x5400_0000 {
            let target = self
                .pc
                .wrapping_add((sext(u64::from((w >> 5) & 0x7ffff), 19) << 2) as u64);
            match x86_cond(w & 15) {
                Some(c) => {
                    self.need_flags(live);
                    self.direct_cond(c, target);
                    if !self.opts.count {
                        // Side exit; host EFLAGS still hold NZCV.
                        self.flags_live = true;
                        return false;
                    }
                    self.direct(self.pc + 4);
                }
                None => self.direct(target),
            }
            return true;
        }
        if w & 0xff00_0000 == 0xd400_0000 {
            let imm = u64::from((w >> 5) & 0xffff);
            let opc = (w >> 21) & 7;
            let ll = w & 31;
            match (opc, ll) {
                (0, 1) => {
                    self.flush_locals();
                    self.set_pc(self.pc + 4);
                    self.a.mov_ri(RAX, imm);
                    self.a.mov_mr(true, Mem::base(RBP, OFF_EXIT_INFO), RAX);
                    self.exit(reason::SVC);
                }
                (1, 0) => {
                    self.flush_locals();
                    self.set_pc(self.pc);
                    self.a.mov_ri(RAX, imm);
                    self.a.mov_mr(true, Mem::base(RBP, OFF_EXIT_INFO), RAX);
                    self.exit(reason::BRK);
                }
                _ => {
                    self.flush_locals();
                    self.set_pc(self.pc);
                    self.exit(reason::HALT);
                }
            }
            return true;
        }
        if w & 0xfe00_0000 == 0xd600_0000 {
            let opc = (w >> 21) & 15;
            let op2 = (w >> 16) & 31;
            let op3 = (w >> 10) & 63;
            let rn = ((w >> 5) & 31) as u8;
            let ok = op2 == 31
                && match opc {
                    0..=2 => op3 == 0 || op3 == 2 || op3 == 3,
                    8 | 9 => op3 == 2 || op3 == 3,
                    _ => false,
                };
            if !ok {
                self.flush_locals();
                self.set_pc(self.pc);
                self.a.mov_ri(RAX, u64::from(w));
                self.a.mov_mr(true, Mem::base(RBP, OFF_EXIT_INFO), RAX);
                self.exit(reason::UNDEF);
                return true;
            }
            // PAC-authenticating forms behave as the plain branch: Sable runs
            // without pointer authentication, so pointers carry no signature.
            self.get(RAX, rn, false, true);
            if opc == 1 || opc == 9 {
                self.a.mov_ri_keep_flags(RCX, self.pc + 4);
                self.put(RCX, 30, false, true);
                if !self.opts.count && self.opts.ras {
                    // Predicted indirect call through an out-of-line lookup thunk.
                    self.push_frame();
                    self.a.byte(0xe8);
                    let field = self.a.len();
                    self.a.u32(0);
                    self.thunks.push(field);
                    self.after_call();
                    return false;
                }
            }
            if opc == 2 && !self.opts.count && self.opts.ras {
                // RET: if X30 is the predicted return address, return through
                // the host's return stack; otherwise look it up.
                self.flush_locals();
                self.a.alu_rm(Alu::Cmp, true, RAX, Mem::base(RSP, 8));
                let miss = self.a.jcc8(cc::NE);
                self.a.bytes(&[0xc2, 0x08, 0x00]); // RET 8
                let here = self.a.len();
                self.a.patch8(miss, here);
            }
            self.indirect();
            return true;
        }
        // System
        if w & 0xffff_f01f == 0xd503_201f {
            // Hints: NOP, YIELD, WFE, WFI, SEV, SEVL, PAC hint space, BTI, CSDB...
            // XPACLRI and PACI*/AUTI* in hint space are no-ops without PAC.
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_f0ff == 0xd503_305f {
            // CLREX
            self.a.mov_mi32(true, Mem::base(RBP, OFF_EXCL_SIZE), 0);
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_f0df == 0xd503_309f {
            // DSB / DMB: only barriers ordering stores before loads need code.
            let crm = (w >> 8) & 15;
            if crm & 3 == 3 || crm == 0 {
                self.a.mfence();
            }
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_f0ff == 0xd503_30df || w & 0xffff_f0ff == 0xd503_30ff {
            // ISB, SB
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_ffe0 == 0xd53b_4400 {
            // MRS Xt, FPCR
            self.a.mov_rm(true, RAX, Mem::base(RBP, OFF_FPCR));
            self.put(RAX, (w & 31) as u8, false, true);
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_ffe0 == 0xd53b_d040 {
            // MRS Xt, TPIDR_EL0
            self.a.mov_rm(true, RAX, Mem::base(RBP, OFF_TPIDR));
            self.put(RAX, (w & 31) as u8, false, true);
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_ffe0 == 0xd53b_d060 {
            self.a.mov_rm(true, RAX, Mem::base(RBP, OFF_TPIDRRO));
            self.put(RAX, (w & 31) as u8, false, true);
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_ffe0 == 0xd51b_d040 {
            self.get(RAX, (w & 31) as u8, false, true);
            self.a.mov_mr(true, Mem::base(RBP, OFF_TPIDR), RAX);
            self.flags_live = live;
            return false;
        }
        if w & 0xffff_ffe0 == 0xd50b_7420 && w & 31 != 31 {
            // DC ZVA: zero the 64-byte block (DCZID_EL0 says 64)
            let base = self.base_reg((w & 31) as u8, R11);
            self.a.mov_rr(true, RAX, base);
            self.a.alu_ri(Alu::And, true, RAX, -64);
            self.a.sse(Some(0x66), &[0xef], 0, Rm::Reg(0)); // PXOR xmm0
            for i in 0..4 {
                let m = self.gmem(RAX, 16 * i);
                self.a.movdqu_store(m, 0);
            }
            // a tagged address is redone by the TBI retry (see load_store)
            self.last_put = None;
            return false;
        }
        if w == 0xd500_401f {
            // CFINV
            self.a.bytes(&[0x80, 0x75]); // XOR BYTE [rbp+disp8], 1
            self.a.byte((OFF_FLAGS + 1) as u8);
            self.a.byte(1);
            return false;
        }
        self.helper();
        false
    }

    // ---------- loads and stores ----------
    fn load_store(&mut self, w: u32) {
        let live = self.flags_live;
        let _ = live;
        if w & 0x3f00_0000 == 0x0800_0000 {
            self.exclusive(w);
            return;
        }
        if w & 0x3b00_0000 == 0x1800_0000 {
            self.literal(w);
            return;
        }
        if w & 0x3a00_0000 == 0x2800_0000 {
            self.pair(w);
            return;
        }
        if w & 0x3f20_0c00 == 0x1900_0000 && w & (1 << 26) == 0 {
            // LDAPUR/STLUR (RCpc, unscaled)
            let size = w >> 30;
            let opc = (w >> 22) & 3;
            let rt = (w & 31) as u8;
            let rn = ((w >> 5) & 31) as u8;
            let off = sext(u64::from((w >> 12) & 511), 9) as i32;
            let base = self.base_reg(rn, R11);
            let m = self.gmem(base, off);
            match opc {
                0 => {
                    // STLUR may be unaligned (LSE2): a plain store plus a full
                    // fence, never a split-locked XCHG.
                    self.store_int(m, rt, size, false);
                    self.a.mfence();
                }
                1 => self.load_int(m, rt, size, false, true),
                2 if size < 3 => self.load_int(m, rt, size, true, true),
                3 if size < 2 => self.load_int(m, rt, size, true, false),
                _ => self.helper(),
            }
            return;
        }
        if w & 0x3b00_0000 == 0x3800_0000 || w & 0x3b00_0000 == 0x3900_0000 {
            self.single(w);
            return;
        }
        if w & 0xbf00_0000 == 0x0d00_0000 && self.simd_lane(w) {
            return;
        }
        if w & 0xbf00_0000 == 0x0c00_0000 || w & 0xbf00_0000 == 0x0d00_0000 {
            self.helper(); // other AdvSIMD structure loads/stores
            return;
        }
        self.helper();
    }

    /// LD1/ST1 (single structure, one register): one lane, no offset or
    /// post-indexed by the element size or a register.
    fn simd_lane(&mut self, w: u32) -> bool {
        let q = (w >> 30) & 1;
        let load = w & (1 << 22) != 0;
        let post = w & (1 << 23) != 0;
        let rm = ((w >> 16) & 31) as u8;
        let opcode = (w >> 13) & 7;
        let s = (w >> 12) & 1;
        let size = (w >> 10) & 3;
        let rn = ((w >> 5) & 31) as u8;
        let rt = w & 31;
        if w & (1 << 21) != 0 || (!post && rm != 0) {
            return false;
        }
        let (esz, idx) = match opcode {
            0 => (0, q << 3 | s << 2 | size),
            2 if size & 1 == 0 => (1, q << 2 | s << 1 | size >> 1),
            4 if size == 0 => (2, q << 1 | s),
            4 if size == 1 && s == 0 => (3, q),
            _ => return false,
        };
        let lane = Mem::base(RBP, OFF_V + 16 * rt as i32 + (idx << esz) as i32);
        let base = self.base_reg(rn, R11);
        let b = if post {
            if base != R11 {
                self.a.mov_rr(true, R11, base);
            }
            R11
        } else {
            base
        };
        let m = self.gmem(b, 0);
        let (from, to) = if load { (m, lane) } else { (lane, m) };
        self.load_sized(RAX, from, esz);
        match esz {
            0 => self.a.mov8_mr(to, RAX),
            1 => self.a.mov16_mr(to, RAX),
            _ => self.a.mov_mr(esz == 3, to, RAX),
        }
        if post {
            if rm == 31 {
                self.a.lea(true, R11, Mem::base(R11, 1 << esz));
            } else {
                self.get(RAX, rm, false, true);
                self.a.alu_rr(Alu::Add, true, R11, RAX);
            }
            self.put(R11, rn, true, true);
        }
        true
    }

    /// Integer load of 1<<size bytes from `m` into guest `rt`.
    fn load_int(&mut self, m: Mem, rt: u8, size: u32, signed: bool, wide: bool) {
        let dst = self.host(rt, false).unwrap_or(RAX);
        self.mark_dirty(rt);
        let rm = Rm::Mem(m);
        match (size, signed) {
            (0, false) => self.a.movzx8_rm(dst, rm),
            (1, false) => self.a.movzx16_rm(dst, rm),
            (2, false) => self.a.mov_rm(false, dst, m),
            (3, _) => self.a.mov_rm(true, dst, m),
            (0, true) => self.a.movsx8_rm(wide, dst, rm),
            (1, true) => self.a.movsx16_rm(wide, dst, rm),
            (2, true) => self.a.movsxd_rm(dst, rm),
            _ => unreachable!(),
        }
        if dst == RAX && rt != 31 {
            self.note(rt, true);
            self.a.mov_mr(true, Mem::base(RBP, goff(rt)), RAX);
        }
    }

    fn store_int(&mut self, m: Mem, rt: u8, size: u32, release: bool) {
        let src = match self.host(rt, false) {
            Some(h) => h,
            None => {
                self.get(RAX, rt, false, true);
                RAX
            }
        };
        if release {
            // STLR: XCHG is a store with a full barrier, which also keeps a
            // following LDAR from passing it (RCsc).
            self.a.mov_rr(true, RDX, src);
            match size {
                0 => self.a.xchg8_mr(m, RDX),
                1 => self.a.xchg16_mr(m, RDX),
                2 => self.a.xchg_mr(false, m, RDX),
                _ => self.a.xchg_mr(true, m, RDX),
            }
            return;
        }
        match size {
            0 => self.a.mov8_mr(m, src),
            1 => self.a.mov16_mr(m, src),
            2 => self.a.mov_mr(false, m, src),
            _ => self.a.mov_mr(true, m, src),
        }
    }

    fn load_v(&mut self, m: Mem, t: u32, bytes: u32) {
        let v = vreg(t);
        match bytes {
            16 => {
                self.a.movdqu_load(0, m);
                self.a.movdqu_store(v, 0);
            }
            8 => {
                self.a.movq_load(0, m);
                self.a.movdqu_store(v, 0);
            }
            4 => {
                self.a.movd_load(0, m);
                self.a.movdqu_store(v, 0);
            }
            2 => {
                self.a.movzx16_rm(RAX, Rm::Mem(m));
                self.a.movd_xr(0, RAX);
                self.a.movdqu_store(v, 0);
            }
            _ => {
                self.a.movzx8_rm(RAX, Rm::Mem(m));
                self.a.movd_xr(0, RAX);
                self.a.movdqu_store(v, 0);
            }
        }
    }

    fn store_v(&mut self, m: Mem, t: u32, bytes: u32) {
        let v = vreg(t);
        match bytes {
            16 => {
                self.a.movdqu_load(0, v);
                self.a.movdqu_store(m, 0);
            }
            8 => {
                self.a.mov_rm(true, RAX, v);
                self.a.mov_mr(true, m, RAX);
            }
            4 => {
                self.a.mov_rm(false, RAX, v);
                self.a.mov_mr(false, m, RAX);
            }
            2 => {
                self.a.mov_rm(false, RAX, v);
                self.a.mov16_mr(m, RAX);
            }
            _ => {
                self.a.mov_rm(false, RAX, v);
                self.a.mov8_mr(m, RAX);
            }
        }
    }

    fn literal(&mut self, w: u32) {
        let opc = w >> 30;
        let v = w & (1 << 26) != 0;
        let rt = (w & 31) as u8;
        let addr = self
            .pc
            .wrapping_add((sext(u64::from((w >> 5) & 0x7ffff), 19) << 2) as u64);
        if !v && opc == 3 {
            return; // PRFM literal
        }
        self.a.mov_ri_keep_flags(RCX, addr);
        let m = self.gmem(RCX, 0);
        if v {
            let bytes = match opc {
                0 => 4,
                1 => 8,
                2 => 16,
                _ => {
                    self.helper();
                    return;
                }
            };
            self.load_v(m, u32::from(rt), bytes);
        } else {
            match opc {
                0 => self.load_int(m, rt, 2, false, false),
                1 => self.load_int(m, rt, 3, false, true),
                _ => self.load_int(m, rt, 2, true, true),
            }
        }
    }

    fn single(&mut self, w: u32) {
        let size = w >> 30;
        let v = w & (1 << 26) != 0;
        let opc = (w >> 22) & 3;
        let rt = (w & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let unsigned_imm = w & (1 << 24) != 0;
        if !v && !unsigned_imm && w & (1 << 21) != 0 && (w >> 10) & 3 != 2 {
            // Atomic memory operations (LSE) and LDRAA/LDRAB share this space;
            // their opc bits are acquire/release or PAC flags, not a size.
            if (w >> 10) & 3 == 0 {
                self.atomic(w);
            } else if size == 3 && w & (1 << 10) != 0 {
                let imm = sext(u64::from(((w >> 22) & 1) << 9 | ((w >> 12) & 511)), 10) << 3;
                let base = self.base_reg(rn, R11);
                self.a.lea(true, R11, Mem::base(base, imm as i32));
                let m = self.gmem(R11, 0);
                if w & (1 << 11) != 0 {
                    self.put(R11, rn, true, true);
                }
                self.load_int(m, rt, 3, false, true);
            } else {
                self.helper();
            }
            return;
        }
        // (bytes, load, signed, wide) for integer; for V, bytes and load.
        let (bytes, load, signed, wide) = if v {
            let q = opc >= 2;
            if q && size != 0 {
                self.helper();
                return;
            }
            let bytes = if q { 16 } else { 1u32 << size };
            (bytes, opc & 1 == 1, false, false)
        } else {
            match (size, opc) {
                (_, 0) => (1 << size, false, false, size == 3),
                (_, 1) => (1 << size, true, false, size == 3),
                (3, 2) => {
                    // PRFM / PRFUM
                    return;
                }
                (2, 3) | (3, 3) => {
                    self.helper();
                    return;
                }
                (2, 2) => (4, true, true, true),
                (_, 2) => (1 << size, true, true, true),
                (_, _) => (1 << size, true, true, false),
            }
        };
        let log = bytes.trailing_zeros();
        if unsigned_imm {
            let off = (((w >> 10) & 0xfff) << log) as i32;
            let base = self.base_reg(rn, R11);
            let m = self.gmem(base, off);
            self.access(m, v, rt, log, load, signed, wide);
            return;
        }
        let bit21 = w & (1 << 21) != 0;
        let mode = (w >> 10) & 3;
        if !bit21 {
            let off = sext(u64::from((w >> 12) & 511), 9) as i32;
            match mode {
                0 | 2 => {
                    let base = self.base_reg(rn, R11);
                    let m = self.gmem(base, off);
                    self.access(m, v, rt, log, load, signed, wide);
                }
                1 => {
                    // post-index
                    let base = self.base_reg(rn, R11);
                    if base != R11 {
                        self.a.mov_rr(true, R11, base);
                    }
                    let m = self.gmem(R11, 0);
                    self.access(m, v, rt, log, load, signed, wide);
                    self.a.lea(true, R11, Mem::base(R11, off));
                    self.put(R11, rn, true, true);
                }
                _ => {
                    // pre-index
                    let base = self.base_reg(rn, R11);
                    self.a.lea(true, R11, Mem::base(base, off));
                    let m = self.gmem(R11, 0);
                    self.access(m, v, rt, log, load, signed, wide);
                    self.put(R11, rn, true, true);
                }
            }
            return;
        }
        match mode {
            2 => {
                // register offset
                let rm = ((w >> 16) & 31) as u8;
                let option = (w >> 13) & 7;
                let s = w & (1 << 12) != 0;
                if option & 2 == 0 {
                    self.helper();
                    return;
                }
                self.get(RCX, rm, false, true);
                self.extend(RCX, option);
                let shift = if s { log } else { 0 };
                let base = self.base_reg(rn, R11);
                let m = if shift <= 3 {
                    let scale = 1u8 << shift;
                    if self.identity {
                        Mem::indexed(base, RCX, scale, 0)
                    } else {
                        self.a.lea(true, R11, Mem::indexed(base, RCX, scale, 0));
                        self.gmem(R11, 0)
                    }
                } else {
                    self.a.shift_ri(Shift::Shl, true, RCX, shift as u8);
                    self.a.lea(true, R11, Mem::indexed(base, RCX, 1, 0));
                    self.gmem(R11, 0)
                };
                self.access(m, v, rt, log, load, signed, wide);
            }
            0 if !v => self.atomic(w),
            _ if !v && size == 3 && w & (1 << 10) != 0 => {
                // LDRAA/LDRAB: scaled signed 10-bit offset, optional pre-index.
                let imm = sext(u64::from(((w >> 22) & 1) << 9 | ((w >> 12) & 511)), 10) << 3;
                let base = self.base_reg(rn, R11);
                self.a.lea(true, R11, Mem::base(base, imm as i32));
                let m = self.gmem(R11, 0);
                if w & (1 << 11) != 0 {
                    self.put(R11, rn, true, true);
                }
                self.load_int(m, rt, 3, false, true);
            }
            _ => self.helper(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn access(&mut self, m: Mem, v: bool, rt: u8, log: u32, load: bool, signed: bool, wide: bool) {
        match (v, load) {
            (true, true) => self.load_v(m, u32::from(rt), 1 << log),
            (true, false) => self.store_v(m, u32::from(rt), 1 << log),
            (false, true) => self.load_int(m, rt, log, signed, wide),
            (false, false) => self.store_int(m, rt, log, false),
        }
    }

    fn pair(&mut self, w: u32) {
        let opc = w >> 30;
        let v = w & (1 << 26) != 0;
        let mode = (w >> 23) & 3;
        let load = w & (1 << 22) != 0;
        let rt = (w & 31) as u8;
        let rt2 = ((w >> 10) & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let (log, signed) = if v {
            match opc {
                0 => (2, false),
                1 => (3, false),
                2 => (4, false),
                _ => {
                    self.helper();
                    return;
                }
            }
        } else {
            match (opc, load) {
                (0, _) => (2, false),
                (1, true) => (2, true),
                (2, _) => (3, false),
                _ => {
                    self.helper(); // STGP and reserved
                    return;
                }
            }
        };
        let bytes = 1i32 << log;
        let off = sext(u64::from((w >> 15) & 127), 7) as i32 * bytes;
        let base = self.base_reg(rn, R11);
        let (addr, writeback) = match mode {
            1 => {
                self.a.mov_rr(true, R11, base);
                (R11, Some(off))
            }
            3 => {
                self.a.lea(true, R11, Mem::base(base, off));
                (R11, Some(0))
            }
            _ => (base, None),
        };
        let disp = if mode == 0 || mode == 2 { off } else { 0 };
        let m1 = self.gmem(addr, disp);
        let m2 = self.gmem(addr, disp + bytes);
        if v {
            if load {
                self.load_v(m1, u32::from(rt), bytes as u32);
                self.load_v(m2, u32::from(rt2), bytes as u32);
            } else {
                self.store_v(m1, u32::from(rt), bytes as u32);
                self.store_v(m2, u32::from(rt2), bytes as u32);
            }
        } else if load {
            let wide = log == 3 || signed;
            let ld = |t: &mut Self, m: Mem, dst: u8| {
                if signed {
                    t.a.movsxd_rm(dst, Rm::Mem(m));
                } else {
                    t.a.mov_rm(log == 3, dst, m);
                }
            };
            ld(self, m1, RAX);
            ld(self, m2, RDX);
            self.put(RAX, rt, false, wide);
            self.put(RDX, rt2, false, wide);
        } else {
            self.store_int(m1, rt, log, false);
            self.store_int(m2, rt2, log, false);
        }
        if let Some(post) = writeback {
            if post != 0 {
                self.a.lea(true, R11, Mem::base(R11, post));
            }
            self.put(R11, rn, true, true);
        }
    }

    /// Load/store exclusive, load-acquire/store-release, CAS, CASP.
    fn exclusive(&mut self, w: u32) {
        let size = w >> 30;
        let o2 = w & (1 << 23) != 0;
        let l = w & (1 << 22) != 0;
        let o1 = w & (1 << 21) != 0;
        let rs = ((w >> 16) & 31) as u8;
        let rt2 = ((w >> 10) & 31) as u8;
        let rn = ((w >> 5) & 31) as u8;
        let rt = (w & 31) as u8;
        let base = self.base_reg(rn, R11);
        if base != R11 {
            self.a.mov_rr(true, R11, base);
        }
        let base = R11;
        let m = self.gmem(base, 0);
        match (o2, o1) {
            (true, false) => {
                // LDAR/LDLAR (plain x86 loads are acquire) or STLR/STLLR.
                if l {
                    self.load_int(m, rt, size, false, size == 3);
                } else {
                    self.store_int(m, rt, size, true);
                }
            }
            (true, true) => {
                // CAS{A,L,AL}{B,H,,}: RAX = expected; [m] := Rt if equal; Rs := old.
                if rt2 != 31 {
                    self.helper();
                    return;
                }
                self.get(RAX, rs, false, size == 3);
                self.get(RDX, rt, false, size == 3);
                // Use the address in R11 so RDX/RAX stay free.
                match size {
                    0 => self.a.lock_cmpxchg8(m, RDX),
                    1 => self.a.lock_cmpxchg16(m, RDX),
                    2 => self.a.lock_cmpxchg(false, m, RDX),
                    _ => self.a.lock_cmpxchg(true, m, RDX),
                }
                match size {
                    0 => self.a.movzx8_rm(RAX, Rm::Reg(RAX)),
                    1 => self.a.movzx16_rm(RAX, Rm::Reg(RAX)),
                    _ => {}
                }
                self.put(RAX, rs, false, size == 3);
            }
            (false, true) if size < 2 => {
                // CASP: pairs of W (64-bit cmpxchg) or X (CMPXCHG16B).
                if rt2 != 31 || rs & 1 != 0 || rt & 1 != 0 {
                    self.helper();
                    return;
                }
                self.helper();
            }
            (false, o1) => {
                // LDXR/LDAXR/LDXP/LDAXP, STXR/STLXR/STXP/STLXP
                let pair = o1;
                if l {
                    if pair {
                        self.helper();
                        return;
                    }
                    // One load feeds both the register and the monitor, so a
                    // concurrent write between them can't be missed by STXR.
                    self.load_sized(RAX, m, size);
                    self.a.mov_mr(true, Mem::base(RBP, OFF_EXCL_VAL), RAX);
                    self.a.mov_mr(true, Mem::base(RBP, OFF_EXCL_ADDR), R11);
                    self.a
                        .mov_mi32(true, Mem::base(RBP, OFF_EXCL_SIZE), 1 << size);
                    let _ = rt2;
                    self.put(RAX, rt, false, size == 3);
                } else {
                    if pair {
                        self.helper();
                        return;
                    }
                    // STXR: succeed iff the monitor matches and memory still
                    // holds the value LDXR saw (CMPXCHG makes it atomic).
                    self.a.alu_rmi(
                        Alu::Cmp,
                        true,
                        Rm::Mem(Mem::base(RBP, OFF_EXCL_SIZE)),
                        1 << size,
                    );
                    let fail1 = self.a.jcc32(cc::NE);
                    self.a
                        .alu_rm(Alu::Cmp, true, R11, Mem::base(RBP, OFF_EXCL_ADDR));
                    let fail2 = self.a.jcc32(cc::NE);
                    self.a.mov_rm(true, RAX, Mem::base(RBP, OFF_EXCL_VAL));
                    self.get(RDX, rt, false, true);
                    match size {
                        0 => self.a.lock_cmpxchg8(m, RDX),
                        1 => self.a.lock_cmpxchg16(m, RDX),
                        2 => self.a.lock_cmpxchg(false, m, RDX),
                        _ => self.a.lock_cmpxchg(true, m, RDX),
                    }
                    self.a.setcc(cc::NE, RAX);
                    self.a.movzx8_rm(RAX, Rm::Reg(RAX));
                    let done = self.a.jmp8();
                    let fail = self.a.len();
                    self.a.patch32(fail1, fail);
                    self.a.patch32(fail2, fail);
                    self.a.mov_ri_keep_flags(RAX, 1);
                    let end = self.a.len();
                    self.a.patch8(done, end);
                    self.a.mov_mi32(true, Mem::base(RBP, OFF_EXCL_SIZE), 0);
                    self.put(RAX, rs, false, false);
                }
            }
        }
    }

    /// LSE atomic memory operations (LDADD..LDUMIN, SWP, LDAPR).
    fn atomic(&mut self, w: u32) {
        let size = w >> 30;
        let rs = ((w >> 16) & 31) as u8;
        let o3 = w & (1 << 15) != 0;
        let opc = (w >> 12) & 7;
        let rn = ((w >> 5) & 31) as u8;
        let rt = (w & 31) as u8;
        let wide = size == 3;
        let base = self.base_reg(rn, R11);
        if base != R11 {
            self.a.mov_rr(true, R11, base);
        }
        let m = self.gmem(R11, 0);
        if o3 {
            match opc {
                0 => {
                    // SWP
                    self.get(RAX, rs, false, wide);
                    match size {
                        0 => self.a.xchg8_mr(m, RAX),
                        1 => self.a.xchg16_mr(m, RAX),
                        2 => self.a.xchg_mr(false, m, RAX),
                        _ => self.a.xchg_mr(true, m, RAX),
                    }
                    self.zext(RAX, size);
                    self.put(RAX, rt, false, wide);
                }
                4 if rs == 31 => {
                    // LDAPR
                    self.load_int(m, rt, size, false, wide);
                }
                _ => self.helper(),
            }
            return;
        }
        if opc == 0 {
            // LDADD: LOCK XADD
            self.get(RAX, rs, false, wide);
            match size {
                0 => self.a.lock_xadd8(m, RAX),
                1 => self.a.lock_xadd16(m, RAX),
                2 => self.a.lock_xadd(false, m, RAX),
                _ => self.a.lock_xadd(true, m, RAX),
            }
            self.zext(RAX, size);
            self.put(RAX, rt, false, wide);
            return;
        }
        // CMPXCHG loop: RAX = old, RDX = new.
        self.get(RCX, rs, false, wide);
        self.load_sized(RAX, m, size);
        let top = self.a.len();
        self.a.mov_rr(true, RDX, RAX);
        match opc {
            1 => {
                // RDX &= ~RCX
                self.a.push(RCX);
                self.a.not(true, RCX);
                self.a.alu_rr(Alu::And, true, RDX, RCX);
                self.a.pop(RCX);
            }
            2 => self.a.alu_rr(Alu::Xor, true, RDX, RCX),
            3 => self.a.alu_rr(Alu::Or, true, RDX, RCX),
            _ => {
                // SMAX, SMIN, UMAX, UMIN on `size`-bit values.
                let signed = opc == 4 || opc == 5;
                let max = opc == 4 || opc == 6;
                // Compare sign/zero-extended copies in RSP-free scratch: use the
                // stack for one temporary.
                self.a.push(RCX);
                self.a.push(RAX);
                if signed {
                    self.sext_reg(RCX, size);
                    self.sext_reg(RAX, size);
                } else {
                    self.zext(RCX, size);
                    self.zext(RAX, size);
                }
                self.a.alu_rr(Alu::Cmp, true, RAX, RCX);
                self.a.pop(RAX);
                self.a.pop(RCX);
                // keep = old if (old >= rs for max) else rs
                let c = match (signed, max) {
                    (true, true) => cc::L,
                    (true, false) => cc::G,
                    (false, true) => cc::B,
                    (false, false) => cc::A,
                };
                self.a.cmov(c, true, RDX, RCX);
            }
        }
        match size {
            0 => self.a.lock_cmpxchg8(m, RDX),
            1 => self.a.lock_cmpxchg16(m, RDX),
            2 => self.a.lock_cmpxchg(false, m, RDX),
            _ => self.a.lock_cmpxchg(true, m, RDX),
        }
        let again = self.a.jcc32(cc::NE);
        self.a.patch32(again, top);
        self.zext(RAX, size);
        self.put(RAX, rt, false, wide);
    }

    fn load_sized(&mut self, dst: u8, m: Mem, size: u32) {
        match size {
            0 => self.a.movzx8_rm(dst, Rm::Mem(m)),
            1 => self.a.movzx16_rm(dst, Rm::Mem(m)),
            2 => self.a.mov_rm(false, dst, m),
            _ => self.a.mov_rm(true, dst, m),
        }
    }
    fn zext(&mut self, r: u8, size: u32) {
        match size {
            0 => self.a.movzx8_rm(r, Rm::Reg(r)),
            1 => self.a.movzx16_rm(r, Rm::Reg(r)),
            2 => self.a.mov_rr(false, r, r),
            _ => {}
        }
    }
    fn sext_reg(&mut self, r: u8, size: u32) {
        match size {
            0 => self.a.movsx8_rm(true, r, Rm::Reg(r)),
            1 => self.a.movsx16_rm(true, r, Rm::Reg(r)),
            2 => self.a.movsxd_rm(r, Rm::Reg(r)),
            _ => {}
        }
    }

    // ---------- FP / SIMD ----------
    fn simd_fp(&mut self, w: u32, live: bool) {
        if !self.simd_fp_native(w, live) {
            self.helper();
        }
    }
}

#[allow(dead_code)]
fn _unused(_: &State) {}
