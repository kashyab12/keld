//! Host/guest transitions for the Darwin personality.
//!
//! Guest code runs natively on the host thread. It reaches the "kernel" only
//! through `svc #0x80` (BSD syscalls with x16 > 0, Mach traps with x16 < 0,
//! machdep calls with x16 = 0x80000000, and Sable's own host-dyld helper stubs).
//! The process's seccomp filter (confine/seccomp.rs) traps every syscall whose
//! instruction pointer lies outside the host's own executable mappings, so
//! each guest `svc` arrives here as a SIGSYS with the guest registers in the
//! signal frame; nothing in guest code has to be rewritten for that. Host
//! calls meet the allowlist (confine/policy.rs).
//!
//! The guest's TLS register is TPIDRRO_EL0, which Linux user space cannot set,
//! so guest reads of it are rewritten at map time to TPIDR_EL0 (see `patch`).
//! TPIDR_EL0 therefore holds the guest TSD base while guest code runs and the
//! glibc thread pointer while host code runs. Every handler runs on a per-thread
//! alternate signal stack aligned to `ALT_SIZE`; its first word holds the host
//! thread pointer, so the entry stub can find it without TLS.

use super::sys::{self, SigAction, StackT};
use std::ffi::c_void;

pub const ALT_SIZE: usize = 1 << 20;

core::arch::global_asm!(
    r#"
    .text
    .balign 16
    .globl sable_darwin_signal
    .type sable_darwin_signal, %function
// x0 = signo, x1 = siginfo, x2 = ucontext. sp is on this thread's alt stack.
sable_darwin_signal:
    mov x9, sp
    and x9, x9, #{mask}
    mrs x3, tpidr_el0
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    ldr x10, [x9]
    msr tpidr_el0, x10
    bl sable_darwin_signal_rust
    msr tpidr_el0, x0
    ldp x29, x30, [sp], #16
    ret
    .size sable_darwin_signal, . - sable_darwin_signal

    .balign 16
    .globl sable_darwin_enter
    .type sable_darwin_enter, %function
// x0 = *const GuestRegs (x[31], sp, pc, tpidr). Never returns.
sable_darwin_enter:
    ldr x1, [x0, #264]
    msr tpidr_el0, x1
    ldr x1, [x0, #248]
    mov sp, x1
    ldr x17, [x0, #256]
    ldp x2, x3, [x0, #16]
    ldp x4, x5, [x0, #32]
    ldp x6, x7, [x0, #48]
    ldp x8, x9, [x0, #64]
    ldp x10, x11, [x0, #80]
    ldp x12, x13, [x0, #96]
    ldp x14, x15, [x0, #112]
    ldr x16, [x0, #128]
    ldp x18, x19, [x0, #144]
    ldp x20, x21, [x0, #160]
    ldp x22, x23, [x0, #176]
    ldp x24, x25, [x0, #192]
    ldp x26, x27, [x0, #208]
    ldp x28, x29, [x0, #224]
    ldr x30, [x0, #240]
    ldp x0, x1, [x0, #0]
    br x17
    .size sable_darwin_enter, . - sable_darwin_enter
"#,
    mask = const !(ALT_SIZE as u64 - 1),
);

unsafe extern "C" {
    fn sable_darwin_signal();
    fn sable_darwin_enter(regs: *const GuestRegs) -> !;
}

#[repr(C)]
#[derive(Clone, Default)]
pub struct GuestRegs {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub tpidr: u64,
}

/// Linux aarch64 `ucontext_t` mcontext accessors.
pub struct Frame(pub *mut u8);

impl Frame {
    const REGS: usize = 184;
    pub fn x(&self, i: usize) -> u64 {
        unsafe { *(self.0.add(Self::REGS + i * 8) as *const u64) }
    }
    pub fn set_x(&mut self, i: usize, v: u64) {
        unsafe { *(self.0.add(Self::REGS + i * 8) as *mut u64) = v }
    }
    pub fn sp(&self) -> u64 {
        unsafe { *(self.0.add(432) as *const u64) }
    }
    pub fn set_sp(&mut self, v: u64) {
        unsafe { *(self.0.add(432) as *mut u64) = v }
    }
    pub fn pc(&self) -> u64 {
        unsafe { *(self.0.add(440) as *const u64) }
    }
    pub fn set_pc(&mut self, v: u64) {
        unsafe { *(self.0.add(440) as *mut u64) = v }
    }
    pub fn pstate(&self) -> u64 {
        unsafe { *(self.0.add(448) as *const u64) }
    }
    pub fn set_carry(&mut self, on: bool) {
        let p = unsafe { &mut *(self.0.add(448) as *mut u64) };
        if on { *p |= 1 << 29 } else { *p &= !(1 << 29) }
    }
    pub fn fault_address(&self) -> u64 {
        unsafe { *(self.0.add(176) as *const u64) }
    }
    /// Signal mask restored by sigreturn.
    pub fn clear_sigmask(&mut self) {
        unsafe { *(self.0.add(40) as *mut u64) = 0 }
    }
}

/// The calling thread's alternate signal stack mapping, unmapped when the
/// thread ends. Sable starts a host thread per mk_timer arm (display links
/// arm one 60 times a second), so a stack kept per thread is a leak: 2 MiB of
/// address space and its touched pages each, about 140 MB per instance after
/// a few minutes. Guest threads that end in bsdthread_terminate exit from the
/// signal handler on this stack and never run thread-local destructors.
struct AltStack(usize);

impl Drop for AltStack {
    fn drop(&mut self) {
        let off = StackT {
            sp: std::ptr::null_mut(),
            flags: 2, // SS_DISABLE
            size: 0,
        };
        unsafe {
            if sys::sigaltstack(&off, std::ptr::null_mut()) == 0 {
                sys::munmap(self.0 as *mut c_void, ALT_SIZE * 2);
            }
        }
    }
}

thread_local! {
    static ALTSTACK: std::cell::RefCell<Option<AltStack>> = const { std::cell::RefCell::new(None) };
}

/// Give the calling host thread an aligned alternate signal stack whose first
/// word is its host thread pointer.
pub fn install_altstack() {
    unsafe {
        let raw = sys::mmap(
            std::ptr::null_mut(),
            ALT_SIZE * 2,
            sys::PROT_READ | sys::PROT_WRITE,
            sys::MAP_PRIVATE | sys::MAP_ANON | sys::MAP_NORESERVE,
            -1,
            0,
        );
        assert!(raw != sys::MAP_FAILED, "altstack mmap failed");
        let base = (raw as usize + ALT_SIZE - 1) & !(ALT_SIZE - 1);
        let tp: u64;
        core::arch::asm!("mrs {}, tpidr_el0", out(reg) tp);
        *(base as *mut u64) = tp;
        // the rest of the first page is this thread's direct-call context
        // (direct.rs): x18 in guest code points here
        *((base + super::direct::ENTRY as usize) as *mut u64) = super::direct::entry_address();
        ALT_BASE.with(|b| b.set(base as u64));
        let from = super::direct::STACK_FROM as usize;
        let ss = StackT {
            sp: (base + from) as *mut c_void,
            flags: 0,
            size: ALT_SIZE - from,
        };
        assert!(
            sys::sigaltstack(&ss, std::ptr::null_mut()) == 0,
            "sigaltstack failed"
        );
        // a second install replaces the first: unmap the old one without
        // disabling the stack just installed
        if let Some(old) = ALTSTACK.with(|a| a.borrow_mut().replace(AltStack(raw as usize))) {
            sys::munmap(old.0 as *mut c_void, ALT_SIZE * 2);
            std::mem::forget(old);
        }
        super::prof::arm_thread();
    }
}

pub fn install_handlers() {
    for sig in [
        sys::SIGSYS,
        sys::SIGSEGV,
        sys::SIGBUS,
        sys::SIGILL,
        sys::SIGTRAP,
        sys::SIGFPE,
        sys::SIGUSR1,
        sys::SIGUSR2,
        sys::SIGPROF,
        super::signal::SIG_INTERRUPT,
    ] {
        let act = SigAction {
            handler: sable_darwin_signal as *const () as usize,
            mask: [0; 16],
            // SIGSYS is not deferred: most of Sable runs inside its handler,
            // and a host call the sandbox refuses there raises a nested SIGSYS
            // (on the same alternate stack) that must reach the handler to
            // become EPERM, rather than kill the process.
            flags: (sys::SA_SIGINFO
                | sys::SA_ONSTACK
                | if sig == sys::SIGUSR1 || sig == sys::SIGUSR2 || sig == sys::SIGPROF {
                    sys::SA_RESTART
                } else if sig == sys::SIGSYS {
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

#[unsafe(no_mangle)]
extern "C" fn sable_darwin_signal_rust(sig: i32, info: *mut u8, uc: *mut u8, guest_tp: u64) -> u64 {
    let mut frame = Frame(uc);
    super::dispatch(sig, info, &mut frame, guest_tp)
}

/// Native execution shares nothing that a fork must privatize.
pub fn after_fork() {}

/// Native execution needs no translation invalidation (see mem::patch_exec).
pub fn code_changed(_addr: u64, _len: u64) {}

thread_local! {
    static ALT_BASE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// This thread's alternate stack base (x18 in direct mode).
pub fn alt_base() -> u64 {
    ALT_BASE.with(|b| b.get())
}

pub fn enter(regs: &GuestRegs) -> ! {
    let mut r = regs.clone();
    if super::direct::enabled() {
        // the platform register: guest code never uses it (direct.rs)
        r.x[18] = ALT_BASE.with(|b| b.get());
    }
    unsafe { sable_darwin_enter(&r) }
}
