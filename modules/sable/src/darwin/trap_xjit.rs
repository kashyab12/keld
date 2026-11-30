//! Host/guest transitions for the Darwin personality on x86-64 Linux.
//!
//! The same interface as `trap.rs` (arm64), with guest code running under
//! xjit instead of natively. Every guest thread is a host thread looping in
//! `Jit::run`; `svc #0x80` comes back as `Exit::Svc` with the guest registers
//! in xjit's `State`, so `Frame` is a view of that state and no seccomp filter
//! or signal frame is involved. `mrs TPIDRRO_EL0` (the Darwin TSD base) reads
//! `State::tpidrro`, so guest code is never rewritten.
//!
//! Signals still arrive for thread sampling (SIGUSR2, thread_get_state),
//! profiling (SIGPROF), the watchdog (SIGUSR1) and faults. A handler that
//! interrupted translated code recovers the guest PC from the host PC
//! (`Jit::guest_pc`) and the pinned registers from the host context; others
//! use the state at the thread's last exit.

use super::sys::{self, SigAction, StackT};
use crate::xjit::{Exit, IBTC_ENTRIES, Jit, Options, State};
use std::cell::Cell;
use std::sync::{Arc, OnceLock};

pub const ALT_SIZE: usize = 1 << 20;

#[repr(C)]
#[derive(Clone, Default)]
pub struct GuestRegs {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    /// Darwin TSD base (TPIDRRO_EL0).
    pub tpidr: u64,
}

/// The guest registers of the calling thread (xjit `State`).
pub struct Frame {
    st: *mut State,
    fault: u64,
}

impl Frame {
    fn st(&self) -> &State {
        // SAFETY: points at the live state of this thread (or a snapshot).
        unsafe { &*self.st }
    }
    fn st_mut(&mut self) -> &mut State {
        // SAFETY: as above.
        unsafe { &mut *self.st }
    }
    pub fn x(&self, i: usize) -> u64 {
        if i < 31 { self.st().x[i] } else { 0 }
    }
    pub fn set_x(&mut self, i: usize, v: u64) {
        if i < 31 {
            self.st_mut().x[i] = v;
        }
    }
    pub fn sp(&self) -> u64 {
        self.st().sp
    }
    pub fn set_sp(&mut self, v: u64) {
        self.st_mut().sp = v;
    }
    pub fn pc(&self) -> u64 {
        self.st().pc
    }
    pub fn set_pc(&mut self, v: u64) {
        self.st_mut().pc = v;
    }
    pub fn pstate(&self) -> u64 {
        self.st().nzcv()
    }
    pub fn set_carry(&mut self, on: bool) {
        let n = self.st().nzcv();
        let n = if on { n | 1 << 29 } else { n & !(1 << 29) };
        self.st_mut().set_nzcv(n);
    }
    pub fn fault_address(&self) -> u64 {
        self.fault
    }
    pub fn clear_sigmask(&mut self) {}
}

static JIT: OnceLock<Arc<Jit>> = OnceLock::new();

/// The process's translator (guest addresses are host addresses).
pub fn jit() -> &'static Arc<Jit> {
    JIT.get_or_init(|| {
        Jit::new(Options {
            identity: true,
            ..Options::from_env()
        })
        .inspect(|j| {
            // Translations persist under the patch cache (writable inside the
            // sandbox): SABLE_XJIT_CACHE=0 turns this off, or names another root.
            let root = match std::env::var("SABLE_XJIT_CACHE") {
                Ok(v) if v == "0" => None,
                Ok(v) => Some(std::path::PathBuf::from(v)),
                Err(_) => std::env::var_os("SABLE_SIM_CACHE")
                    .map(|c| std::path::PathBuf::from(c).join("xjit")),
            };
            if let Some(root) = root
                && let Err(e) = j.enable_cache(&root)
            {
                super::log(&format!("xjit: translation cache off: {e}"));
            }
        })
        .unwrap_or_else(|e| {
            super::log(&format!("xjit: {e}"));
            unsafe { sys::_exit(125) }
        })
    })
}

/// Write out stored translations (at exit).
pub fn cache_flush() {
    if let Some(j) = JIT.get() {
        let (loaded, stored) = j.cache_flush();
        if std::env::var_os("SABLE_TIMING").is_some() {
            super::log(&format!(
                "xjit: translation cache: {loaded} blocks reused, {stored} stored"
            ));
        }
    }
}

thread_local! {
    /// A tagged-access retry is running on this thread (a fault now is fatal).
    static RETRYING: Cell<bool> = const { Cell::new(false) };
    /// This thread's guest state while it runs guest code.
    static CURRENT: Cell<*mut State> = const { Cell::new(std::ptr::null_mut()) };
}

/// Give the calling host thread an alternate signal stack (handlers run on it).
pub fn install_altstack() {
    unsafe {
        let raw = sys::mmap(
            std::ptr::null_mut(),
            ALT_SIZE,
            sys::PROT_READ | sys::PROT_WRITE,
            sys::MAP_PRIVATE | sys::MAP_ANON | sys::MAP_NORESERVE,
            -1,
            0,
        );
        assert!(raw != sys::MAP_FAILED, "altstack mmap failed");
        let ss = StackT {
            sp: raw,
            flags: 0,
            size: ALT_SIZE,
        };
        assert!(
            sys::sigaltstack(&ss, std::ptr::null_mut()) == 0,
            "sigaltstack failed"
        );
        super::prof::arm_thread();
    }
}

pub fn install_handlers() {
    for sig in [
        sys::SIGSEGV,
        sys::SIGBUS,
        sys::SIGILL,
        sys::SIGTRAP,
        sys::SIGFPE,
        sys::SIGUSR1,
        sys::SIGUSR2,
        sys::SIGPROF,
    ] {
        let act = SigAction {
            handler: signal as *const () as usize,
            mask: [0; 16],
            flags: (sys::SA_SIGINFO
                | sys::SA_ONSTACK
                | if sig == sys::SIGUSR1 || sig == sys::SIGUSR2 || sig == sys::SIGPROF {
                    sys::SA_RESTART
                } else if sig == sys::SIGSEGV {
                    // a fault inside the tagged-access retry must reach us
                    sys::SA_NODEFER
                } else {
                    0
                }) as i32,
            restorer: 0,
        };
        unsafe {
            sys::sigaction(
                sig,
                &act as *const SigAction as *const u8,
                std::ptr::null_mut(),
            )
        };
    }
    let ign = SigAction {
        handler: 1,
        mask: [0; 16],
        flags: 0,
        restorer: 0,
    };
    unsafe {
        sys::sigaction(
            sys::SIGPIPE,
            &ign as *const SigAction as *const u8,
            std::ptr::null_mut(),
        )
    };
}

pub fn unblock_all() {
    let empty = 0u64;
    unsafe { sys::pthread_sigmask(2, &empty, std::ptr::null_mut()) };
}

/// Guest code never makes host syscalls under xjit: nothing to filter.
pub fn install_seccomp() -> Result<(), String> {
    Ok(())
}

/// A forked child gets its own copy of the code cache.
pub fn after_fork() {
    if let Some(j) = JIT.get()
        && let Err(e) = j.after_fork()
    {
        super::log(&e);
    }
}

/// Guest code in this range was (re)mapped executable or unmapped.
pub fn code_changed(addr: u64, len: u64) {
    if let Some(j) = JIT.get() {
        j.invalidate(addr, len);
    }
}

// Linux x86-64 ucontext_t: uc_mcontext.gregs at offset 40, in the order
// R8..R15, RDI, RSI, RBP, RBX, RDX, RAX, RCX, RSP, RIP, ...
const GREGS: usize = 40;
const REG_R14: usize = 6;
const REG_R15: usize = 7;
const REG_RSI: usize = 9;
const REG_RBX: usize = 11;
const REG_RIP: usize = 16;

fn greg(uc: *mut u8, i: usize) -> u64 {
    // SAFETY: the kernel's ucontext for this signal.
    unsafe { *(uc.add(GREGS + 8 * i) as *const u64) }
}

/// The interrupted thread's guest registers: the last exit's state, with the
/// PC and pinned registers taken from the host context when the signal hit
/// translated code (block-local registers keep their last stored values).
fn snapshot(uc: *mut u8) -> Option<(State, u64)> {
    let cur = CURRENT.with(|c| c.get());
    if cur.is_null() {
        return None;
    }
    // SAFETY: this thread's live state; the handler runs on the same thread.
    let mut st = unsafe { (*cur).clone() };
    let rip = greg(uc, REG_RIP);
    if let Some(j) = JIT.get()
        && j.in_code(rip)
    {
        if let Some(pc) = j.guest_pc(rip) {
            st.pc = pc;
        }
        st.x[0] = greg(uc, REG_RBX);
        st.x[1] = greg(uc, REG_RSI);
        st.sp = greg(uc, REG_R14);
        st.x[30] = greg(uc, REG_R15);
    }
    Some((st, rip))
}

extern "C" fn signal(sig: i32, info: *mut u8, uc: *mut u8) {
    // si_code 128 (SI_KERNEL): a general-protection fault, here a
    // non-canonical address.
    let code = if info.is_null() {
        0
    } else {
        unsafe { *(info.add(8) as *const i32) }
    };
    if sig == sys::SIGSEGV && RETRYING.with(|r| r.get()) {
        RETRYING.with(|r| r.set(false));
        super::log("xjit: fault while redoing a tagged-pointer access");
        host_fault(sig, info, uc);
    }
    if sig == sys::SIGSEGV && code == 128 {
        // A tagged (top-byte) guest pointer reached a translated access: arm64
        // EL0 ignores the top byte, x86-64 raises #GP. Redo that one access.
        RETRYING.with(|r| r.set(true));
        // SAFETY: the kernel's siginfo/ucontext for this signal.
        let ok = unsafe { crate::xjit::tbi_fixup(info, uc) };
        RETRYING.with(|r| r.set(false));
        if ok {
            return;
        }
    }
    let Some((mut st, rip)) = snapshot(uc) else {
        if matches!(sig, sys::SIGUSR1 | sys::SIGUSR2 | sys::SIGPROF) {
            return;
        }
        host_fault(sig, info, uc);
    };
    let fault = if info.is_null() {
        0
    } else {
        // SAFETY: siginfo_t si_addr at offset 16.
        unsafe { *(info.add(16) as *const u64) }
    };
    let in_code = JIT.get().is_some_and(|j| j.in_code(rip));
    if !in_code && !matches!(sig, sys::SIGUSR1 | sys::SIGUSR2 | sys::SIGPROF) {
        host_fault(sig, info, uc);
    }
    let tp = st.tpidrro;
    let mut frame = Frame { st: &mut st, fault };
    super::dispatch(sig, info, &mut frame, tp);
}

/// A fault in Sable itself (not translated guest code).
fn host_fault(sig: i32, info: *mut u8, uc: *mut u8) -> ! {
    let addr = if info.is_null() {
        0
    } else {
        unsafe { *(info.add(16) as *const u64) }
    };
    super::log(&format!(
        "host signal {sig} at rip={:#x} addr={addr:#x} (in Sable, not guest code)",
        greg(uc, REG_RIP)
    ));
    super::exit(128 + sig)
}

/// A synchronous guest exception reported by xjit (BRK, undefined).
fn guest_fault(st: &mut State, sig: i32, what: &str) -> ! {
    super::log(&format!("xjit: {what}"));
    let mut info = [0u8; 128];
    info[16..24].copy_from_slice(&st.pc.to_le_bytes());
    let tp = st.tpidrro;
    let mut frame = Frame { st, fault: 0 };
    super::dispatch(sig, info.as_mut_ptr(), &mut frame, tp);
    super::exit(128 + sig)
}

/// Run guest code on this thread from `regs` forever (threads end through
/// bsdthread_terminate / exit, which never return here).
pub fn enter(regs: &GuestRegs) -> ! {
    let jit = jit();
    let mut st = Box::new(State {
        x: regs.x,
        sp: regs.sp,
        pc: regs.pc,
        tpidrro: regs.tpidr,
        ..State::default()
    });
    let mut table = vec![[u64::MAX, 0u64]; IBTC_ENTRIES];
    st.ibtc = table.as_mut_ptr();
    let ptr: *mut State = &mut *st;
    CURRENT.with(|c| c.set(ptr));
    loop {
        match jit.run(&mut st) {
            Ok(Exit::Svc(_)) => {
                let tp = st.tpidrro;
                let mut frame = Frame { st: ptr, fault: 0 };
                st.tpidrro = super::dispatch(sys::SIGSYS, std::ptr::null_mut(), &mut frame, tp);
            }
            Ok(Exit::Brk(imm)) => {
                let pc = st.pc;
                guest_fault(&mut st, sys::SIGTRAP, &format!("brk #{imm:#x} at {pc:#x}"))
            }
            Ok(Exit::Undefined(w)) => {
                let pc = st.pc;
                guest_fault(
                    &mut st,
                    sys::SIGILL,
                    &format!("undefined or unsupported instruction {w:#010x} at {pc:#x}"),
                )
            }
            Ok(other) => {
                let pc = st.pc;
                guest_fault(&mut st, sys::SIGILL, &format!("{other:?} at {pc:#x}"))
            }
            Err(e) => {
                super::log(&format!("xjit: {e}"));
                super::exit(125)
            }
        }
    }
}
