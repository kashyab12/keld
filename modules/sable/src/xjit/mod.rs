//! xjit: a dynamic ARM64 -> x86-64 block translator for real framework code.
//!
//! Design (docs/xjit.md): guest code is translated lazily, one basic block at a
//! time, into a shared code cache. Hot guest registers live in fixed host
//! registers across all blocks, the rest in [`State`]. NZCV is kept in x86 form
//! (`LAHF`/`SETO` image, carry stored inverted) so every A64 condition is one
//! x86 `Jcc`/`CMOVcc`, and a flag producer followed by its consumer uses the
//! live host flags. Direct branches are chained by patching `JMP rel32`;
//! indirect branches go through a per-thread inline lookup table. Guest memory
//! is flat: host address = `mem_base` + guest address (`mem_base` = 0 when the
//! guest address space is the host's, as in the Darwin personality and the
//! Linux runner). Instructions without a native translation call the
//! [`interp`] helper, which runs that one instruction on the same state.
//!
//! Only x86-64 Linux hosts run the generated code; the decoder-side helpers
//! (`interp`) are portable.

pub mod interp;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod macho;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod pcache;
pub mod simd;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod translate;
pub mod x86;

use crate::engine::Cpu;

/// Guest CPU state shared by translated code, the helper interpreter and Rust.
/// The first 816 bytes have `Cpu`'s layout (x, sp, pc, remaining, nzcv slot,
/// fpcr, fpsr, v), so FP helpers written for `Cpu` can be reused.
#[repr(C, align(16))]
#[derive(Clone, Debug)]
pub struct State {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub remaining: u64,
    /// NZCV in x86 form while translated code runs: bits 15:8 are the `LAHF`
    /// image (SF=N, ZF=Z, CF=!C), bit 0 is V. Use [`State::nzcv`] to read it.
    pub flags: u64,
    pub fpcr: u64,
    pub fpsr: u64,
    pub _pad0: u64,
    pub v: [u128; 32],
    pub tpidr: u64,
    pub tpidrro: u64,
    /// Exclusive monitor: address, size in bytes (0 = open), loaded value(s).
    pub excl_addr: u64,
    pub excl_size: u64,
    pub excl_val: [u64; 2],
    pub mem_base: u64,
    /// Per-thread indirect-branch table (`IBTC_ENTRIES` x (guest pc, host code)).
    pub ibtc: *mut [u64; 2],
    /// Exit detail: the patch site for a chain request.
    pub exit_info: u64,
    pub scratch: [u64; 6],
    /// Return-address prediction: translated code runs on a per-thread
    /// shadow stack of (guest return PC, host return address) frames. The
    /// Rust stack pointer is saved across translated code.
    pub host_rsp: u64,
    pub shadow_rsp: u64,
    pub shadow_lo: u64,
    pub shadow_limit: u64,
    pub shadow_top: u64,
    pub _pad1: u64,
}

// SAFETY: the raw ibtc pointer is owned by the thread that runs this state.
unsafe impl Send for State {}

pub const OFF_X: i32 = 0;
pub const OFF_SP: i32 = 248;
pub const OFF_PC: i32 = 256;
pub const OFF_REMAINING: i32 = 264;
pub const OFF_FLAGS: i32 = 272;
pub const OFF_FPCR: i32 = 280;
pub const OFF_FPSR: i32 = 288;
pub const OFF_V: i32 = 304;
pub const OFF_TPIDR: i32 = 816;
pub const OFF_TPIDRRO: i32 = 824;
pub const OFF_EXCL_ADDR: i32 = 832;
pub const OFF_EXCL_SIZE: i32 = 840;
pub const OFF_EXCL_VAL: i32 = 848;
pub const OFF_MEM_BASE: i32 = 864;
pub const OFF_IBTC: i32 = 872;
pub const OFF_EXIT_INFO: i32 = 880;
pub const OFF_SCRATCH: i32 = 888;
pub const OFF_HOST_RSP: i32 = 936;
pub const OFF_SHADOW_RSP: i32 = 944;
pub const OFF_SHADOW_LIMIT: i32 = 960;
pub const OFF_SHADOW_TOP: i32 = 968;
/// Shadow stack: frames may use the top half; the rest is headroom for Rust
/// helpers that run on it.
pub const SHADOW_SIZE: usize = 2 << 20;

pub const IBTC_BITS: u32 = 12;
pub const IBTC_ENTRIES: usize = 1 << IBTC_BITS;

/// Convert ARM NZCV (bits 31:28) to the x86 flag image.
pub fn flags_from_nzcv(nzcv: u64) -> u64 {
    let n = (nzcv >> 31) & 1;
    let z = (nzcv >> 30) & 1;
    let c = (nzcv >> 29) & 1;
    let v = (nzcv >> 28) & 1;
    ((n << 7 | z << 6 | (c ^ 1) | 2) << 8) | v
}

/// Convert the x86 flag image to ARM NZCV (bits 31:28).
pub fn nzcv_from_flags(flags: u64) -> u64 {
    let ah = flags >> 8;
    let n = (ah >> 7) & 1;
    let z = (ah >> 6) & 1;
    let c = (ah & 1) ^ 1;
    let v = flags & 1;
    (n << 31) | (z << 30) | (c << 29) | (v << 28)
}

impl Default for State {
    fn default() -> Self {
        Self {
            x: [0; 31],
            sp: 0,
            pc: 0,
            remaining: u64::MAX,
            flags: flags_from_nzcv(0),
            fpcr: 0,
            fpsr: 0,
            _pad0: 0,
            v: [0; 32],
            tpidr: 0,
            tpidrro: 0,
            excl_addr: 0,
            excl_size: 0,
            excl_val: [0; 2],
            mem_base: 0,
            ibtc: std::ptr::null_mut(),
            exit_info: 0,
            scratch: [0; 6],
            host_rsp: 0,
            shadow_rsp: 0,
            shadow_lo: 0,
            shadow_limit: 0,
            shadow_top: 0,
            _pad1: 0,
        }
    }
}

impl State {
    pub fn nzcv(&self) -> u64 {
        nzcv_from_flags(self.flags)
    }
    pub fn set_nzcv(&mut self, nzcv: u64) {
        self.flags = flags_from_nzcv(nzcv);
    }
    pub fn from_cpu(cpu: &Cpu) -> Self {
        let mut s = Self {
            x: cpu.x,
            sp: cpu.sp,
            pc: cpu.pc,
            remaining: cpu.remaining,
            fpcr: cpu.fpcr,
            fpsr: cpu.fpsr,
            v: cpu.v,
            ..Self::default()
        };
        s.set_nzcv(cpu.nzcv);
        s
    }
    pub fn to_cpu(&self, cpu: &mut Cpu) {
        cpu.x = self.x;
        cpu.sp = self.sp;
        cpu.pc = self.pc;
        cpu.remaining = self.remaining;
        cpu.nzcv = self.nzcv();
        cpu.fpcr = self.fpcr;
        cpu.fpsr = self.fpsr;
        cpu.v = self.v;
    }
    /// View the `Cpu`-compatible prefix (with NZCV temporarily in ARM form).
    pub fn with_cpu<R>(&mut self, f: impl FnOnce(&mut Cpu) -> R) -> R {
        let mut cpu = Cpu::new(self.pc, self.remaining);
        self.to_cpu(&mut cpu);
        let r = f(&mut cpu);
        self.x = cpu.x;
        self.sp = cpu.sp;
        self.set_nzcv(cpu.nzcv);
        self.fpcr = cpu.fpcr;
        self.fpsr = cpu.fpsr;
        self.v = cpu.v;
        r
    }
}

/// Why translated execution returned to Rust.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// `SVC #imm`; `pc` is the next instruction.
    Svc(u16),
    /// `BRK #imm`; `pc` is the BRK.
    Brk(u16),
    /// An encoding neither translated nor interpreted; `pc` points at it.
    Undefined(u32),
    /// The instruction budget ran out before the block at `pc`.
    Budget,
    /// `HLT`/`UDF` or another explicit stop.
    Halt,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use runtime::*;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod runtime {
    use super::*;
    use std::{
        collections::HashMap,
        ffi::c_void,
        sync::{Arc, Mutex},
    };

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            off: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
        fn ftruncate(fd: i32, len: i64) -> i32;
        fn close(fd: i32) -> i32;
        fn syscall(n: i64, ...) -> i64;
    }

    /// Load MXCSR for translated code: flags clear, rounding and flush-to-zero
    /// from FPCR (RMode, FZ), all exceptions masked.
    #[inline]
    pub(crate) fn mxcsr_enter(st: &State) {
        let rc = match (st.fpcr >> 22) & 3 {
            0 => 0,
            1 => 2,
            2 => 1,
            _ => 3,
        };
        let fz = if st.fpcr & (1 << 24) != 0 { 0x8040 } else { 0 };
        let v: u32 = 0x1f80 | rc << 13 | fz;
        let mut cur: u32 = 0;
        // SAFETY: STMXCSR into a local; LDMXCSR of a valid control word only
        // when it differs (LDMXCSR is slow).
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut cur, options(nostack));
            // Exception flags stay set (sticky, folded into FPSR by
            // mxcsr_fold); only the control bits are compared.
            if cur & !0x3f != v {
                let keep = v | (cur & 0x3f);
                std::arch::asm!("ldmxcsr [{}]", in(reg) &keep, options(nostack, readonly));
            }
        }
    }

    /// Clear MXCSR exception flags (guest wrote FPSR, or a run starts).
    pub(crate) fn mxcsr_clear_flags() {
        let mut cur: u32 = 0;
        // SAFETY: read-modify-write of MXCSR with only the sticky flags cleared.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut cur, options(nostack));
            let v = cur & !0x3f;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &v, options(nostack, readonly));
        }
    }

    /// Fold the MXCSR exception flags native FP code raised into FPSR
    /// (IE->IOC, ZE->DZC, OE->OFC, UE->UFC, PE->IXC; DE has no Arm meaning
    /// with FZ = 0).
    #[inline]
    pub(crate) fn mxcsr_fold(st: &mut State) {
        let mut v: u32 = 0;
        // SAFETY: STMXCSR into a local.
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack)) };
        let f = v & 0x3f;
        let mut a = 0u64;
        for (from, to) in [(1, 1), (4, 2), (8, 4), (16, 8), (32, 16)] {
            if f & from != 0 {
                a |= to;
            }
        }
        st.fpsr |= a;
    }

    /// Diagnostic (SABLE_XJIT_HELPER_STATS=1): helper calls per encoding.
    pub(crate) static HELPER_STATS: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    pub(crate) static HELPER_COUNTS: std::sync::Mutex<Option<HashMap<u32, u64>>> =
        std::sync::Mutex::new(None);
    static STAT_TRANSLATED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static STAT_INVAL_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static STAT_INVAL_BLOCKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    pub fn helper_report() {
        if HELPER_STATS.load(std::sync::atomic::Ordering::Relaxed) {
            use std::sync::atomic::Ordering::Relaxed;
            eprintln!(
                "xjit: translated {} blocks; invalidation calls {}, blocks invalidated {}",
                STAT_TRANSLATED.load(Relaxed),
                STAT_INVAL_CALLS.load(Relaxed),
                STAT_INVAL_BLOCKS.load(Relaxed)
            );
        }
        if let Some(m) = HELPER_COUNTS.lock().unwrap().as_ref() {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
            for (w, c) in v.iter().take(30) {
                eprintln!("xjit helper {w:#010x} {c}");
            }
        }
    }

    /// Anonymous RW mapping; returns the address or u64::MAX on failure.
    pub(crate) fn map_anon(addr: u64, len: usize, flags: i32) -> u64 {
        // SAFETY: anonymous mapping; callers pass MAP_FIXED_NOREPLACE or no
        // address, so no existing mapping is replaced.
        unsafe { mmap(addr as *mut c_void, len, 3, flags, -1, 0) as u64 }
    }
    pub(crate) fn unmap(addr: u64, len: usize) {
        // SAFETY: the caller owns this mapping.
        unsafe {
            munmap(addr as *mut c_void, len);
        }
    }

    thread_local! {
        /// The state and translator this thread is running guest code with.
        static CURRENT: std::cell::Cell<(*mut State, *const Jit)> =
            const { std::cell::Cell::new((std::ptr::null_mut(), std::ptr::null())) };
    }

    /// From a SIGSEGV handler: if this thread faulted in translated code on a
    /// non-canonical address (a guest pointer with a tag in its top byte,
    /// which arm64 EL0 ignores), redo that guest access and resume. Returns
    /// whether the fault was handled.
    ///
    /// # Safety
    /// `info` and `uc` are the handler's siginfo and ucontext.
    pub unsafe fn tbi_fixup(info: *const u8, uc: *mut u8) -> bool {
        // si_code SI_KERNEL (128): a general-protection fault
        if info.is_null() || unsafe { *(info.add(8) as *const i32) } != 128 {
            return false;
        }
        let (st, jit) = CURRENT.with(|c| c.get());
        if st.is_null() || jit.is_null() {
            return false;
        }
        // SAFETY: set by Jit::run on this thread, live while guest code runs;
        // gregs start at offset 40 of the x86-64 ucontext.
        unsafe { (*jit).retry_untagged(uc.add(40) as *mut u64, &mut *st) }
    }

    /// Exit reasons returned in EAX by generated code.
    pub(crate) mod reason {
        pub const NEXT: u32 = 1;
        pub const LINK: u32 = 2;
        pub const INDIRECT: u32 = 3;
        pub const SVC: u32 = 4;
        pub const BUDGET: u32 = 5;
        pub const UNDEF: u32 = 6;
        pub const BRK: u32 = 7;
        pub const HALT: u32 = 8;
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Options {
        /// Chain direct branches and use the inline indirect-branch table. Off:
        /// every block exit returns to the Rust dispatcher (the reference mode).
        pub chain: bool,
        /// Maintain `State::remaining` per block and stop when it runs out.
        pub count: bool,
        /// Run every instruction through the helper interpreter (diagnostic).
        pub interp_all: bool,
        /// Maximum guest instructions per block.
        pub max_block: usize,
        /// Guest addresses are host addresses (mem_base = 0): frees R15 for a
        /// guest register.
        pub identity: bool,
        /// Predicted calls/returns on the shadow stack (production mode).
        pub ras: bool,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                chain: true,
                count: false,
                interp_all: false,
                max_block: 200,
                identity: false,
                ras: true,
            }
        }
    }

    impl Options {
        /// Defaults plus `SABLE_XJIT_DISPATCH=exit|cache` and
        /// `SABLE_XJIT_INTERP=1`.
        pub fn from_env() -> Self {
            let mut o = Self::default();
            if let Ok(v) = std::env::var("SABLE_XJIT_DISPATCH") {
                o.chain = v != "exit";
            }
            o.interp_all = std::env::var_os("SABLE_XJIT_INTERP").is_some();
            o.ras = std::env::var("SABLE_XJIT_RAS").map_or(true, |v| v != "0");
            o
        }
    }

    /// Executable memory, mapped twice from one memfd: RW for writing, RX for
    /// running. Nothing is ever mapped writable and executable at once.
    struct CodeCache {
        rw: *mut u8,
        rx: *mut u8,
        size: usize,
        used: usize,
        single: bool,
    }

    // SAFETY: the mappings are process-wide; writes happen under Jit's mutex.
    unsafe impl Send for CodeCache {}

    impl CodeCache {
        fn new(size: usize) -> Result<Self, String> {
            if std::env::var_os("SABLE_XJIT_SINGLE_MAP").is_some() {
                // Debug only (x86 emulators such as Rosetta don't observe
                // writes through a second mapping): one RWX mapping.
                // SAFETY: anonymous mapping, checked.
                let p = unsafe { mmap(std::ptr::null_mut(), size, 7, 0x22, -1, 0) };
                if p as isize == -1 {
                    return Err(format!("mmap code: {}", std::io::Error::last_os_error()));
                }
                return Ok(Self {
                    rw: p.cast(),
                    rx: p.cast(),
                    size,
                    used: 0,
                    single: true,
                });
            }
            // SAFETY: plain syscalls; results checked.
            unsafe {
                let name = c"sable-xjit";
                let fd = syscall(319, name.as_ptr(), 1i64 /* MFD_CLOEXEC */) as i32;
                if fd < 0 {
                    return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
                }
                if ftruncate(fd, size as i64) != 0 {
                    close(fd);
                    return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
                }
                let rw = mmap(std::ptr::null_mut(), size, 3, 1 /* SHARED */, fd, 0);
                let rx = mmap(std::ptr::null_mut(), size, 5, 1, fd, 0);
                close(fd);
                if rw as isize == -1 || rx as isize == -1 {
                    return Err(format!("mmap code: {}", std::io::Error::last_os_error()));
                }
                Ok(Self {
                    rw: rw.cast(),
                    rx: rx.cast(),
                    size,
                    used: 0,
                    single: false,
                })
            }
        }
        fn alloc(&mut self, len: usize) -> Result<usize, String> {
            let start = self.used.next_multiple_of(16);
            if start + len > self.size {
                return Err("xjit code cache full".into());
            }
            self.used = start + len;
            Ok(start)
        }
        fn write(&mut self, at: usize, bytes: &[u8]) {
            assert!(at + bytes.len() <= self.size);
            // SAFETY: in-bounds copy into the RW view.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.rw.add(at), bytes.len()) };
        }
        fn rx_addr(&self, at: usize) -> u64 {
            self.rx as u64 + at as u64
        }
        fn offset_of(&self, addr: u64) -> usize {
            (addr - self.rx as u64) as usize
        }
        /// Atomically replace 8 aligned code bytes.
        fn patch_u64(&mut self, at: usize, v: u64) {
            assert!(at.is_multiple_of(8) && at + 8 <= self.size);
            // SAFETY: aligned in-bounds store into the RW view.
            unsafe { (self.rw.add(at) as *mut u64).write_volatile(v) };
        }
        /// Re-back both views with a new memfd holding a copy of the code.
        fn privatize(&mut self) -> Result<(), String> {
            if self.single {
                return Ok(());
            }
            // SAFETY: plain syscalls on our own mappings; only this thread
            // exists in a freshly forked child.
            unsafe {
                let fd = syscall(319, c"sable-xjit".as_ptr(), 1i64) as i32;
                if fd < 0 || ftruncate(fd, self.size as i64) != 0 {
                    return Err("xjit: memfd after fork".into());
                }
                let tmp = mmap(std::ptr::null_mut(), self.size, 3, 1, fd, 0);
                if tmp as isize == -1 {
                    close(fd);
                    return Err("xjit: map after fork".into());
                }
                std::ptr::copy_nonoverlapping(self.rw, tmp.cast(), self.used);
                munmap(tmp, self.size);
                let rw = mmap(self.rw.cast(), self.size, 3, 0x11, fd, 0);
                let rx = mmap(self.rx.cast(), self.size, 5, 0x11, fd, 0);
                close(fd);
                if rw as isize == -1 || rx as isize == -1 {
                    return Err("xjit: remap after fork".into());
                }
            }
            Ok(())
        }
        /// Atomically retarget a 4-aligned rel32 field.
        fn patch_rel32(&mut self, field: usize, target: usize) {
            assert!(field.is_multiple_of(4));
            let rel = (target as i64 - (field as i64 + 4)) as i32;
            // SAFETY: aligned in-bounds 32-bit store into the RW view; x86 makes
            // the aligned store atomic for concurrent instruction fetch.
            unsafe {
                (self.rw.add(field) as *mut i32).write_volatile(rel);
            }
        }
    }

    impl Drop for CodeCache {
        fn drop(&mut self) {
            // SAFETY: owned mappings.
            unsafe {
                munmap(self.rw.cast(), self.size);
                if !self.single {
                    munmap(self.rx.cast(), self.size);
                }
            }
        }
    }

    struct BlockInfo {
        at: usize,
        end: usize,
        dead_off: usize,
        pc_map: Vec<(u32, u64, u32)>,
        local: [u8; 32],
    }

    /// Bumped by every invalidation; each thread clears its indirect table
    /// when it sees a new value.
    static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct Inner {
        cache: CodeCache,
        blocks: HashMap<u64, (usize, bool)>,
        /// Guest PC -> instruction count of each live block (range queries).
        /// (range start, block PC) -> words, for every guest range a block covers.
        by_pc: std::collections::BTreeMap<(u64, u64), usize>,
        block_ranges: HashMap<u64, Vec<(u64, usize)>>,
        /// By code offset: host-PC -> guest-PC maps and guest extents.
        infos: std::collections::BTreeMap<usize, BlockInfo>,
        entry: usize,
        exit: usize,
        tramp_end: usize,
        translated: u64,
        guest_insns: u64,
        /// Stored translations (SABLE_SIM_CACHE / enable_cache).
        pcache: Option<super::pcache::PCache>,
    }

    /// A translator instance: one code cache shared by every thread running
    /// the same guest address space.
    pub struct Jit {
        inner: Mutex<Inner>,
        pub opts: Options,
        entry_fn: unsafe extern "C" fn(*mut State, u64) -> u32,
        exit_addr: u64,
        /// The RX view's range (fixed for the Jit's life), for lock-free checks.
        code_lo: u64,
        code_hi: u64,
    }

    // SAFETY: all mutable state is behind the mutex; code is immutable once
    // published except for atomic rel32 patches.
    unsafe impl Send for Jit {}
    unsafe impl Sync for Jit {}

    /// Statistics for reports.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Stats {
        pub blocks: u64,
        pub guest_instructions: u64,
        pub code_bytes: u64,
        /// Returns to the Rust dispatcher by reason: next, link, indirect miss.
        pub exits: [u64; 3],
    }

    static EXITS: [std::sync::atomic::AtomicU64; 3] = [
        std::sync::atomic::AtomicU64::new(0),
        std::sync::atomic::AtomicU64::new(0),
        std::sync::atomic::AtomicU64::new(0),
    ];

    impl Jit {
        pub fn new(opts: Options) -> Result<Arc<Self>, String> {
            HELPER_STATS.store(
                std::env::var_os("SABLE_XJIT_HELPER_STATS").is_some(),
                std::sync::atomic::Ordering::Relaxed,
            );
            let size = std::env::var("SABLE_XJIT_CACHE_MB")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(512)
                << 20;
            let mut cache = CodeCache::new(size)?;
            let (entry_code, exit_off) = translate::trampolines(opts.identity);
            let entry = cache.alloc(entry_code.len())?;
            cache.write(entry, &entry_code);
            let exit = entry + exit_off;
            let entry_addr = cache.rx_addr(entry);
            let code_lo = cache.rx as u64;
            let code_hi = code_lo + cache.size as u64;
            let exit_addr = cache.rx_addr(exit);
            // SAFETY: the entry trampoline follows the SysV ABI: (state, code) -> u32.
            let entry_fn = unsafe {
                std::mem::transmute::<u64, unsafe extern "C" fn(*mut State, u64) -> u32>(entry_addr)
            };
            Ok(Arc::new(Self {
                inner: Mutex::new(Inner {
                    cache,
                    blocks: HashMap::new(),
                    infos: std::collections::BTreeMap::new(),
                    by_pc: std::collections::BTreeMap::new(),
                    block_ranges: HashMap::new(),
                    entry,
                    exit,
                    tramp_end: entry + entry_code.len(),
                    translated: 0,
                    guest_insns: 0,
                    pcache: None,
                }),
                opts,
                entry_fn,
                exit_addr,
                code_lo,
                code_hi,
            }))
        }

        /// The guest PC of the instruction whose translation contains host
        /// address `rip` (None outside translated code). Call only from a
        /// thread interrupted in translated code (it holds no translator lock).
        pub fn guest_pc(&self, rip: u64) -> Option<u64> {
            if !self.in_code(rip) {
                return None;
            }
            let inner = self.inner.lock().ok()?;
            let rx = inner.cache.rx as u64;
            if rip < rx || rip >= rx + inner.cache.used as u64 {
                return None;
            }
            let off = (rip - rx) as usize;
            let (_, b) = inner.infos.range(..=off).next_back()?;
            if off >= b.end {
                return None;
            }
            let i = b
                .pc_map
                .partition_point(|&(o, _, _)| o as usize <= off - b.at);
            b.pc_map.get(i.checked_sub(1)?).map(|&(_, pc, _)| pc)
        }

        /// A translated memory access faulted on a non-canonical (tagged) address:
        /// re-run that guest instruction in the interpreter, which ignores the
        /// top byte as arm64 EL0 does, and resume at the next instruction.
        /// `gregs` is the signal context's register array (Linux x86-64 order);
        /// `st` the thread's live state. False if it can't be done.
        ///
        /// # Safety
        /// `gregs` points at the 23 general registers of the interrupted
        /// thread's ucontext, and `st` is that thread's state.
        pub unsafe fn retry_untagged(&self, gregs: *mut u64, st: &mut State) -> bool {
            // host register number -> index in gregs
            const GI: [usize; 16] = [13, 14, 12, 11, 15, 10, 9, 8, 0, 1, 2, 3, 4, 5, 6, 7];
            // SAFETY: caller contract.
            if !self.in_code(unsafe { *gregs.add(16) }) {
                return false;
            }
            let Ok(inner) = self.inner.lock() else {
                return false;
            };
            // SAFETY: caller contract.
            let g = |i: usize| unsafe { *gregs.add(i) };
            let rip = g(16);
            let rx = inner.cache.rx as u64;
            if rip < rx || rip >= rx + inner.cache.used as u64 {
                return false;
            }
            let off = (rip - rx) as usize;
            let Some((_, b)) = inner.infos.range(..=off).next_back() else {
                return false;
            };
            if off >= b.end {
                return false;
            }
            let i = b
                .pc_map
                .partition_point(|&(o, _, _)| o as usize <= off - b.at);
            let (Some(&(_, pc, valid)), Some(&(next, _, _))) =
                (b.pc_map.get(i.wrapping_sub(1)), b.pc_map.get(i))
            else {
                return false;
            };

            let fixed: &[(u8, u8)] = if self.opts.identity {
                &translate::MAP_ID
            } else {
                &translate::MAP
            };
            let mut gs = st.clone();
            for &(gr, hr) in fixed {
                let v = g(GI[hr as usize]);
                if gr == 31 {
                    gs.sp = v
                } else {
                    gs.x[gr as usize] = v
                }
            }
            for gr in 0..31usize {
                let hr = b.local[gr];
                if hr != 0xff && valid & (1 << gr) != 0 {
                    gs.x[gr] = g(GI[hr as usize]);
                }
            }
            // SAFETY: the guest instruction at `pc` was translated from mapped code.
            let word = unsafe { (st.mem_base.wrapping_add(pc) as *const u32).read_unaligned() };
            let before = gs.x;
            if interp::exec(&mut gs, word, pc) != Ok(interp::Flow::Next) {
                return false;
            }
            if std::env::var_os("SABLE_XJIT_TRACE_TBI").is_some() {
                let locals: Vec<String> = (0..31)
                    .filter(|&g| b.local[g] != 0xff)
                    .map(|g| {
                        format!(
                            "x{g}=h{}{}",
                            b.local[g],
                            if valid & (1 << g) != 0 { "" } else { "*" }
                        )
                    })
                    .collect();
                let changed: Vec<String> = (0..31)
                    .filter(|&g| before[g] != gs.x[g])
                    .map(|g| format!("x{g}:{:#x}->{:#x}", before[g], gs.x[g]))
                    .collect();
                eprintln!(
                    "xjit tbi: pc={pc:#x} word={word:#010x} block={:#x}+{} next={next} locals[{}] changed[{}]",
                    b.pc_map[0].1,
                    off - b.at,
                    locals.join(" "),
                    changed.join(" ")
                );
            }
            for &(gr, hr) in fixed {
                let v = if gr == 31 { gs.sp } else { gs.x[gr as usize] };
                // SAFETY: caller contract.
                unsafe { *gregs.add(GI[hr as usize]) = v };
            }
            for gr in 0..31usize {
                let hr = b.local[gr];
                if hr != 0xff {
                    // SAFETY: caller contract.
                    unsafe { *gregs.add(GI[hr as usize]) = gs.x[gr] };
                }
            }
            let resume = rx + (b.at + next as usize) as u64;
            let (ibtc, flags) = (st.ibtc, st.flags);
            *st = gs;
            st.ibtc = ibtc;
            st.flags = flags;
            // SAFETY: caller contract.
            unsafe { *gregs.add(16) = resume };
            true
        }

        /// Is `rip` inside translated code?
        /// Lock-free: a thread interrupted here holds no translator lock, so
        /// a fault handler may then take it.
        pub fn in_code(&self, rip: u64) -> bool {
            rip >= self.code_lo && rip < self.code_hi
        }

        /// Guest code in `[start, start+len)` changed or went away: every
        /// block translated from it is redirected to its dead stub, which
        /// re-enters the dispatcher for a fresh translation.
        pub fn invalidate(&self, start: u64, len: u64) {
            STAT_INVAL_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut inner = self.inner.lock().unwrap();
            let end = start.saturating_add(len);
            // Blocks are at most max_block instructions (+ superblock calls
            // continue, but never past max_block words): look back that far.
            let back = 4 * (self.opts.max_block as u64 + 1);
            let mut dead: Vec<u64> = inner
                .by_pc
                .range((start.saturating_sub(back), 0)..(end, 0))
                .filter(|&(&(r, _), &n)| r + 4 * n as u64 > start)
                .map(|(&(_, pc), _)| pc)
                .collect();
            dead.sort_unstable();
            dead.dedup();
            if dead.is_empty() {
                return;
            }
            STAT_INVAL_BLOCKS.fetch_add(dead.len() as u64, std::sync::atomic::Ordering::Relaxed);
            for pc in &dead {
                for (r, _) in inner.block_ranges.remove(pc).unwrap_or_default() {
                    inner.by_pc.remove(&(r, *pc));
                }
            }
            for pc in dead {
                let (at, _) = inner.blocks.remove(&pc).unwrap();
                let Some(dead_off) = inner.infos.get(&at).map(|b| b.dead_off) else {
                    continue;
                };
                let rel = (dead_off as i64 - 5) as i32;
                let mut patch = [0x90u8; 8];
                patch[0] = 0xe9;
                patch[1..5].copy_from_slice(&rel.to_le_bytes());
                inner.cache.patch_u64(at, u64::from_le_bytes(patch));
            }
            EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }

        /// In a forked child: give it a private copy of the code cache (the
        /// memfd is shared with the parent and its other children).
        pub fn after_fork(&self) -> Result<(), String> {
            let mut inner = self.inner.lock().unwrap();
            if let Some(c) = inner.pcache.as_mut() {
                c.after_fork();
            }
            inner.cache.privatize()
        }

        /// Store translations under `root` and reuse them across processes:
        /// a subdirectory per translator build, CPU features and options.
        pub fn enable_cache(&self, root: &std::path::Path) -> Result<(), String> {
            let exe = std::env::current_exe().and_then(std::fs::metadata);
            let mut key = Vec::new();
            if let Ok(m) = &exe {
                use std::os::unix::fs::MetadataExt;
                key.extend(m.len().to_le_bytes());
                key.extend(m.mtime().to_le_bytes());
                key.extend(m.mtime_nsec().to_le_bytes());
                key.extend(m.ino().to_le_bytes());
            } else {
                return Err("xjit cache: cannot identify the sable binary".into());
            }
            for f in [
                std::is_x86_feature_detected!("avx512vl"),
                std::is_x86_feature_detected!("avx2"),
                std::is_x86_feature_detected!("fma"),
                std::is_x86_feature_detected!("sse4.1"),
                std::env::var("SABLE_XJIT_VREGS").is_ok_and(|v| v == "0"),
                self.opts.chain,
                self.opts.count,
                self.opts.interp_all,
                self.opts.identity,
                self.opts.ras,
            ] {
                key.push(f as u8);
            }
            key.extend((self.opts.max_block as u64).to_le_bytes());
            key.push(super::pcache::FORMAT);
            let fp = super::pcache::fnv(0, &key);
            let c = super::pcache::PCache::open(&root.join(format!("{fp:016x}")))?;
            self.inner.lock().unwrap().pcache = Some(c);
            Ok(())
        }

        /// Write out stored translations not yet on disk; (loaded, stored).
        pub fn cache_flush(&self) -> (u64, u64) {
            let mut inner = self.inner.lock().unwrap();
            match inner.pcache.as_mut() {
                Some(c) => {
                    c.flush();
                    (c.loaded, c.stored)
                }
                None => (0, 0),
            }
        }

        /// Drop every translation (no thread may be running guest code).
        pub fn reset(&self) {
            let mut inner = self.inner.lock().unwrap();
            inner.blocks.clear();
            inner.infos.clear();
            inner.by_pc.clear();
            inner.block_ranges.clear();
            // Code space is not reused: emulators of x86 (Rosetta) may not see
            // writes through the RW alias to code they already ran.
            let _ = inner.tramp_end;
        }

        pub fn stats(&self) -> Stats {
            let inner = self.inner.lock().unwrap();
            Stats {
                blocks: inner.translated,
                guest_instructions: inner.guest_insns,
                code_bytes: inner.cache.used as u64,
                exits: [0, 1, 2].map(|i| EXITS[i].load(std::sync::atomic::Ordering::Relaxed)),
            }
        }

        /// Host code address for the block at `pc`, translating it if needed.
        fn block(&self, inner: &mut Inner, pc: u64, mem_base: u64) -> Result<usize, String> {
            if let Some(&(at, _)) = inner.blocks.get(&pc) {
                return Ok(at);
            }
            let block = match inner.pcache.as_mut().and_then(|c| c.lookup(pc, mem_base)) {
                Some(b) => b,
                None => {
                    let b = translate::translate(pc, mem_base, &self.opts)?;
                    if let Some(c) = inner.pcache.as_mut() {
                        c.record(pc, &b);
                    }
                    b
                }
            };
            let at = inner.cache.alloc(block.code.len())?;
            let mut code = block.code;
            let base = inner.cache.rx_addr(at);
            for (field, target) in &block.abs_jumps {
                let target = match target {
                    translate::Target::Exit => inner.exit,
                    translate::Target::Entry => inner.entry,
                };
                let rel = (target as i64 - (at + field + 4) as i64) as i32;
                code[*field..field + 4].copy_from_slice(&rel.to_le_bytes());
            }
            for field in &block.self_addrs {
                // imm64 holding the RX address of the rel32 patch site that follows.
                let site = u64::from_le_bytes(code[*field..field + 8].try_into().unwrap());
                code[*field..field + 8].copy_from_slice(&(base + site).to_le_bytes());
            }
            for &field in &block.helper_sites {
                let helper = interp::xjit_helper as *const () as u64;
                code[field..field + 8].copy_from_slice(&helper.to_le_bytes());
            }
            inner.cache.write(at, &code);
            static DUMP: std::sync::OnceLock<Option<std::ffi::OsString>> =
                std::sync::OnceLock::new();
            static PERFMAP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if let Some(dir) = DUMP.get_or_init(|| std::env::var_os("SABLE_XJIT_DUMP")) {
                // Debug: raw x86 of each block, named by guest PC and host address.
                let path = std::path::Path::new(&dir).join(format!("{at:08x}-{pc:x}.bin"));
                let _ = std::fs::write(path, &code);
            }
            if *PERFMAP.get_or_init(|| std::env::var_os("SABLE_XJIT_PERFMAP").is_some()) {
                // Debug: perf's /tmp/perf-PID.map, one line per block, named by guest PC.
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(format!("/tmp/perf-{}.map", std::process::id()))
                {
                    let _ = writeln!(f, "{base:x} {:x} g_{pc:x}", code.len());
                }
            }
            inner.blocks.insert(pc, (at, block.reads_flags));
            for &(r, n) in &block.ranges {
                inner.by_pc.insert((r, pc), n);
            }
            inner.block_ranges.insert(pc, block.ranges.clone());
            STAT_TRANSLATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            inner.infos.insert(
                at,
                BlockInfo {
                    at,
                    end: at + code.len(),
                    dead_off: block.dead_off,
                    pc_map: block.pc_map,
                    local: block.local,
                },
            );
            inner.translated += 1;
            inner.guest_insns += block.guest_len as u64;
            let _ = self.exit_addr;
            Ok(at)
        }

        /// Clear this thread's indirect table after an invalidation.
        fn check_epoch(&self, state: &mut State) {
            let e = EPOCH.load(std::sync::atomic::Ordering::Acquire);
            if state.scratch[5] != e {
                state.scratch[5] = e;
                if !state.ibtc.is_null() {
                    // SAFETY: this thread's table.
                    unsafe {
                        std::slice::from_raw_parts_mut(state.ibtc, IBTC_ENTRIES).fill([u64::MAX, 0])
                    };
                }
            }
        }

        /// Host code for `state.pc`: the thread's table, else the shared map.
        fn lookup(&self, state: &mut State) -> Result<u64, String> {
            let index = ((state.pc >> 2) as usize) & (IBTC_ENTRIES - 1);
            // SAFETY: this thread's table, IBTC_ENTRIES entries.
            let entry = unsafe { *state.ibtc.add(index) };
            if entry[0] == state.pc {
                return Ok(entry[1]);
            }
            let mut inner = self.inner.lock().unwrap();
            let at = self.block(&mut inner, state.pc, state.mem_base)?;
            let code = inner.cache.rx_addr(at);
            // SAFETY: as above.
            unsafe { *state.ibtc.add(index) = [state.pc, code] };
            Ok(code)
        }

        /// Run translated code from `state.pc` until something needs Rust.
        /// Give `state` its shadow stack (kept for the state's lifetime; see
        /// `release`).
        fn ensure_shadow(state: &mut State) -> Result<(), String> {
            if state.shadow_lo != 0 {
                return Ok(());
            }
            let lo = map_anon(0, SHADOW_SIZE, 0x22 | 0x4000);
            if lo == u64::MAX {
                return Err("xjit: shadow stack mmap failed".into());
            }
            state.shadow_lo = lo;
            // Keep a sentinel frame above the top: an unmatched RET compares
            // against it and falls back to the lookup.
            state.shadow_top = lo + SHADOW_SIZE as u64 - 64;
            // SAFETY: inside the new mapping.
            unsafe {
                std::slice::from_raw_parts_mut(state.shadow_top as *mut u64, 8).fill(u64::MAX)
            };
            state.shadow_rsp = state.shadow_top;
            state.shadow_limit = lo + (SHADOW_SIZE / 2) as u64;
            Ok(())
        }

        /// Free a state's shadow stack (states that are thrown away).
        pub fn release(state: &mut State) {
            if state.shadow_lo != 0 {
                unmap(state.shadow_lo, SHADOW_SIZE);
                state.shadow_lo = 0;
                state.shadow_rsp = 0;
            }
        }

        pub fn run(&self, state: &mut State) -> Result<Exit, String> {
            Self::ensure_shadow(state)?;
            let prev = CURRENT.with(|c| c.replace((state as *mut State, self as *const Jit)));
            let r = self.run_owned(state);
            CURRENT.with(|c| c.set(prev));
            r
        }

        fn run_owned(&self, state: &mut State) -> Result<Exit, String> {
            let mut table: Vec<[u64; 2]>;
            let own_table = state.ibtc.is_null();
            if own_table {
                table = vec![[u64::MAX, 0]; IBTC_ENTRIES];
                state.ibtc = table.as_mut_ptr();
            } else {
                table = Vec::new();
            }
            let result = self.run_inner(state);
            if own_table {
                state.ibtc = std::ptr::null_mut();
                drop(table);
            }
            result
        }

        fn run_inner(&self, state: &mut State) -> Result<Exit, String> {
            mxcsr_clear_flags();
            self.check_epoch(state);
            let mut code = self.lookup(state)?;
            loop {
                // SAFETY: `code` is a published block; generated code accesses
                // `state` and guest memory at mem_base + address only.
                mxcsr_enter(state);
                let why = unsafe { (self.entry_fn)(state, code) };
                mxcsr_fold(state);
                self.check_epoch(state);
                if (reason::NEXT..=reason::INDIRECT).contains(&why) {
                    EXITS[(why - 1) as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                match why {
                    reason::NEXT => {
                        // Unchained dispatch: the per-thread table first, the
                        // shared map (under the lock) on a miss.
                        code = self.lookup(state)?;
                    }
                    reason::LINK => {
                        let mut inner = self.inner.lock().unwrap();
                        let at = self.block(&mut inner, state.pc, state.mem_base)?;
                        let site = inner.cache.offset_of(state.exit_info);
                        let reads_flags = inner.blocks[&state.pc].1;
                        if state.scratch[0] != 0 && reads_flags {
                            // Deferred-flags exit into a block that reads NZCV:
                            // route through the exit's save stub.
                            let jump = inner.cache.offset_of(state.scratch[0]);
                            let save = inner.cache.offset_of(state.scratch[1]);
                            inner.cache.patch_rel32(jump, at);
                            inner.cache.patch_rel32(site, save);
                        } else {
                            inner.cache.patch_rel32(site, at);
                        }
                        code = inner.cache.rx_addr(at);
                    }
                    reason::INDIRECT => {
                        let mut inner = self.inner.lock().unwrap();
                        let at = self.block(&mut inner, state.pc, state.mem_base)?;
                        code = inner.cache.rx_addr(at);
                        let index = ((state.pc >> 2) as usize) & (IBTC_ENTRIES - 1);
                        // SAFETY: the table belongs to this thread and has
                        // IBTC_ENTRIES entries.
                        unsafe {
                            *state.ibtc.add(index) = [state.pc, code];
                        }
                    }
                    reason::SVC => return Ok(Exit::Svc(state.exit_info as u16)),
                    reason::BRK => return Ok(Exit::Brk(state.exit_info as u16)),
                    reason::BUDGET => return Ok(Exit::Budget),
                    reason::UNDEF => return Ok(Exit::Undefined(state.exit_info as u32)),
                    reason::HALT => return Ok(Exit::Halt),
                    other => return Err(format!("xjit: bad exit reason {other}")),
                }
            }
        }
    }

    /// Map `[addr, addr+len)` RW at exactly that address (test harnesses).
    pub fn map_fixed(addr: u64, len: usize) -> Result<(), String> {
        let start = addr & !0xfff;
        let end = (addr + len as u64).next_multiple_of(0x1000);
        if map_anon(start, (end - start) as usize, 0x22 | 0x10_0000) != start {
            return Err(format!(
                "map_fixed {start:#x}: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
    /// Unmap a range mapped with [`map_fixed`].
    pub fn unmap_range(addr: u64, len: usize) {
        let start = addr & !0xfff;
        let end = (addr + len as u64).next_multiple_of(0x1000);
        unmap(start, (end - start) as usize);
    }

    /// A flat guest address space for tests and fixtures: `size` bytes of
    /// PROT_NONE reserve with guest address 0 at `base`.
    pub struct Flat {
        pub base: *mut u8,
        pub size: usize,
    }

    impl Flat {
        pub fn reserve(size: usize) -> Result<Self, String> {
            // SAFETY: anonymous private reserve; checked.
            let p = unsafe { mmap(std::ptr::null_mut(), size, 0, 0x22 | 0x4000, -1, 0) };
            if p as isize == -1 {
                return Err(format!("reserve: {}", std::io::Error::last_os_error()));
            }
            Ok(Self {
                base: p.cast(),
                size,
            })
        }
        /// Make `[addr, addr+len)` readable and writable (page-rounded).
        pub fn map(&mut self, addr: u64, len: usize) -> Result<(), String> {
            let start = addr & !0xfff;
            let end = (addr + len as u64).next_multiple_of(0x1000);
            if end as usize > self.size {
                return Err("flat map out of range".into());
            }
            // SAFETY: inside our reserve; MAP_FIXED replaces only our own pages.
            let p = unsafe {
                mmap(
                    self.base.add(start as usize).cast(),
                    (end - start) as usize,
                    3,
                    0x32,
                    -1,
                    0,
                )
            };
            if p as isize == -1 {
                return Err(format!("map: {}", std::io::Error::last_os_error()));
            }
            Ok(())
        }
        pub fn write(&mut self, addr: u64, bytes: &[u8]) {
            assert!(addr as usize + bytes.len() <= self.size);
            // SAFETY: caller mapped this range.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    self.base.add(addr as usize),
                    bytes.len(),
                )
            }
        }
        pub fn read(&self, addr: u64, len: usize) -> &[u8] {
            assert!(addr as usize + len <= self.size);
            // SAFETY: caller mapped this range.
            unsafe { std::slice::from_raw_parts(self.base.add(addr as usize), len) }
        }
    }

    impl Drop for Flat {
        fn drop(&mut self) {
            // SAFETY: owned reserve.
            unsafe {
                munmap(self.base.cast(), self.size);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout() {
        assert_eq!(std::mem::offset_of!(State, sp), OFF_SP as usize);
        assert_eq!(std::mem::offset_of!(State, pc), OFF_PC as usize);
        assert_eq!(
            std::mem::offset_of!(State, remaining),
            OFF_REMAINING as usize
        );
        assert_eq!(std::mem::offset_of!(State, flags), OFF_FLAGS as usize);
        assert_eq!(std::mem::offset_of!(State, fpcr), OFF_FPCR as usize);
        assert_eq!(std::mem::offset_of!(State, fpsr), OFF_FPSR as usize);
        assert_eq!(std::mem::offset_of!(State, v), OFF_V as usize);
        assert_eq!(std::mem::offset_of!(State, tpidr), OFF_TPIDR as usize);
        assert_eq!(std::mem::offset_of!(State, tpidrro), OFF_TPIDRRO as usize);
        assert_eq!(
            std::mem::offset_of!(State, excl_addr),
            OFF_EXCL_ADDR as usize
        );
        assert_eq!(
            std::mem::offset_of!(State, excl_size),
            OFF_EXCL_SIZE as usize
        );
        assert_eq!(std::mem::offset_of!(State, excl_val), OFF_EXCL_VAL as usize);
        assert_eq!(std::mem::offset_of!(State, mem_base), OFF_MEM_BASE as usize);
        assert_eq!(std::mem::offset_of!(State, ibtc), OFF_IBTC as usize);
        assert_eq!(
            std::mem::offset_of!(State, exit_info),
            OFF_EXIT_INFO as usize
        );
        assert_eq!(std::mem::offset_of!(State, scratch), OFF_SCRATCH as usize);
        assert_eq!(std::mem::offset_of!(State, host_rsp), OFF_HOST_RSP as usize);
        assert_eq!(
            std::mem::offset_of!(State, shadow_rsp),
            OFF_SHADOW_RSP as usize
        );
        assert_eq!(
            std::mem::offset_of!(State, shadow_limit),
            OFF_SHADOW_LIMIT as usize
        );
        assert_eq!(
            std::mem::offset_of!(State, shadow_top),
            OFF_SHADOW_TOP as usize
        );
        for nzcv in 0..16u64 {
            assert_eq!(nzcv_from_flags(flags_from_nzcv(nzcv << 28)), nzcv << 28);
        }
    }
}
