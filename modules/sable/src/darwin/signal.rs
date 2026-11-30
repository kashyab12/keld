//! Darwin signals for guest code, after XNU's bsd/kern/kern_sig.c and
//! bsd/dev/arm64/unix_signal.c (read for semantics).
//!
//! Signal numbers are Darwin's everywhere the guest sees them. A disposition
//! is the guest's handler and the trampoline libsystem_platform registered
//! with it (`__sigaction`). Each guest thread has a mask, a pending set and an
//! alternate stack; process-directed signals (kill, alarms) go to a thread
//! that does not block them.
//!
//! Delivery happens when a Darwin call returns to the guest: the guest's
//! registers (general, FP/SIMD, flags) go into a Darwin `mcontext64` on the
//! guest stack with a `ucontext` and `siginfo`, and the thread enters the
//! trampoline (x0 handler, x1 infostyle, x2 signal, x3 siginfo, x4 ucontext,
//! x5 token), which calls the handler and then `sigreturn`. A call the signal
//! interrupted is restarted (SA_RESTART, and mach_msg always) or returns
//! EINTR. Another thread is reached with a host real-time signal: in guest
//! code it is delivered at once; in a blocking call the wait returns and the
//! signal is delivered when the call does.

// under xjit delivery is not wired yet (see `deliver`)
#![cfg_attr(not(target_arch = "aarch64"), allow(dead_code, unused_imports))]

use super::trap::Frame;
use super::{Ret, rd32, rd64, sys, wr_bytes, wr32, wr64};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// The host signal that interrupts a guest thread (SIGRTMIN + 8).
pub const SIG_INTERRUPT: i32 = 42;

const SIGKILL: u32 = 9;
const SIGSTOP: u32 = 17;
const SIGALRM: u32 = 14;
const UNMASKABLE: u32 = (1 << (SIGKILL - 1)) | (1 << (SIGSTOP - 1));

const SA_ONSTACK: u32 = 0x1;
const SA_RESTART: u32 = 0x2;
const SA_RESETHAND: u32 = 0x4;
const SA_NODEFER: u32 = 0x10;
const SA_SIGINFO: u32 = 0x40;

const UC_TRAD: u64 = 1;
const UC_FLAVOR: u64 = 30;
const EINTR: u64 = 4;
const SS_ONSTACK: u32 = 1;
const SS_DISABLE: u32 = 4;

#[derive(Clone, Copy, Default)]
struct Action {
    handler: u64, // 0 SIG_DFL, 1 SIG_IGN
    tramp: u64,
    mask: u32,
    flags: u32,
}

#[derive(Default)]
struct ThreadSig {
    pending: AtomicU32,
    mask: AtomicU32,
    linux_tid: std::sync::atomic::AtomicI32,
    /// sigaltstack: (sp, size, flags)
    alt: Mutex<(u64, u64, u32)>,
    /// sigsuspend's caller mask, restored by the handler's sigreturn
    suspended: Mutex<Option<u32>>,
}

struct Itimer {
    deadline: Option<std::time::Instant>,
    interval: std::time::Duration,
}

struct State {
    actions: [Action; 32],
    threads: HashMap<u32, Arc<ThreadSig>>,
    process_pending: u32,
    itimer: Itimer,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// sigsuspend waiters
static CV: Condvar = Condvar::new();
/// Signals pending anywhere: every call's exit checks this one load first.
static ANY_PENDING: AtomicU32 = AtomicU32::new(0);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap();
    let s = g.get_or_insert_with(|| State {
        actions: [Action::default(); 32],
        threads: HashMap::new(),
        process_pending: 0,
        itimer: Itimer {
            deadline: None,
            interval: std::time::Duration::ZERO,
        },
    });
    f(s)
}

fn bit(sig: u32) -> u32 {
    1 << (sig - 1)
}

/// The calling guest thread's record.
fn me() -> Arc<ThreadSig> {
    let port = super::mach::thread_port();
    let tid = super::cur(|t| t.linux_tid);
    with(|s| {
        let t = s.threads.entry(port).or_default().clone();
        t.linux_tid.store(tid, Ordering::Relaxed);
        t
    })
}

/// Default action of a signal nobody handles: ignore, or end the process.
fn default_ignores(sig: u32) -> bool {
    // SIGURG, SIGSTOP/TSTP/CONT/CHLD/TTIN/TTOU (no job control here), SIGIO,
    // SIGWINCH, SIGINFO
    matches!(sig, 16..=23 | 28 | 29)
}

/// Darwin -> Linux signal numbers (for other processes and exit statuses).
pub fn to_linux(sig: u32) -> u32 {
    match sig {
        7 => 7,   // SIGEMT: none; SIGBUS's number is harmless
        10 => 7,  // SIGBUS
        12 => 31, // SIGSYS
        16 => 23, // SIGURG
        17 => 19, // SIGSTOP
        18 => 20, // SIGTSTP
        19 => 18, // SIGCONT
        20 => 17, // SIGCHLD
        23 => 29, // SIGIO
        29 => 28, // SIGINFO: none; SIGWINCH is closest in being harmless
        30 => 10, // SIGUSR1
        31 => 12, // SIGUSR2
        s => s,
    }
}

/// A signal for one thread (`port`) or the process (`None`). Ignored
/// signals are discarded when generated, as XNU does.
pub fn post(port: Option<u32>, sig: u32) {
    if sig == 0 || sig >= 32 {
        return;
    }
    let target = with(|s| {
        let a = s.actions[sig as usize];
        if a.handler == 1 || (a.handler == 0 && default_ignores(sig)) {
            return None;
        }
        let t = match port {
            Some(p) => s.threads.entry(p).or_default().clone(),
            None => {
                // a thread that does not block it, else the process
                match s
                    .threads
                    .values()
                    .find(|t| t.mask.load(Ordering::Relaxed) & bit(sig) == 0)
                {
                    Some(t) => t.clone(),
                    None => {
                        if s.process_pending & bit(sig) == 0 {
                            s.process_pending |= bit(sig);
                            ANY_PENDING.fetch_add(1, Ordering::Release);
                        }
                        return None;
                    }
                }
            }
        };
        if t.pending.fetch_or(bit(sig), Ordering::Relaxed) & bit(sig) == 0 {
            ANY_PENDING.fetch_add(1, Ordering::Release);
        }
        Some(t)
    });
    CV.notify_all();
    super::mach::MSG_CV.notify_all();
    if let Some(t) = target {
        let tid = t.linux_tid.load(Ordering::Relaxed);
        let me = super::cur(|t| t.linux_tid);
        if tid != 0 && tid != me {
            let pid = unsafe { sys::getpid() };
            unsafe {
                sys::raw(
                    sys::nr::TGKILL,
                    [pid as u64, tid as u64, SIG_INTERRUPT as u64, 0, 0, 0],
                )
            };
        }
    }
}

/// The calling thread has a signal it would take now (blocking waits poll
/// this and return early).
pub fn interrupted() -> bool {
    if ANY_PENDING.load(Ordering::Acquire) == 0 {
        return false;
    }
    let Some(t) = existing() else {
        return false;
    };
    let pend = t.pending.load(Ordering::Relaxed) | with(|s| s.process_pending);
    pend & !t.mask.load(Ordering::Relaxed) != 0
}

fn existing() -> Option<Arc<ThreadSig>> {
    let port = super::cur(|t| t.port);
    if port == 0 {
        return None;
    }
    let g = STATE.lock().unwrap();
    g.as_ref().and_then(|s| s.threads.get(&port).cloned())
}

/// The next signal the calling thread takes, removed from pending.
fn take(t: &ThreadSig) -> Option<(u32, Action)> {
    with(|s| {
        let mask = t.mask.load(Ordering::Relaxed);
        let mine = t.pending.load(Ordering::Relaxed) & !mask;
        let proc_ = s.process_pending & !mask;
        let set = if mine != 0 { mine } else { proc_ };
        if set == 0 {
            return None;
        }
        let sig = set.trailing_zeros() + 1;
        if mine != 0 {
            t.pending.fetch_and(!bit(sig), Ordering::Relaxed);
        } else {
            s.process_pending &= !bit(sig);
        }
        ANY_PENDING.fetch_sub(1, Ordering::Release);
        let a = s.actions[sig as usize];
        if a.handler > 1 && a.flags & SA_RESETHAND != 0 {
            s.actions[sig as usize] = Action::default();
        }
        Some((sig, a))
    })
}

// ---- system calls ----

/// __sigaction(sig, struct __sigaction *act, struct sigaction *oact)
pub fn sigaction(a: &[u64; 8]) -> Ret {
    let (sig, act, oact) = (a[0] as u32, a[1], a[2]);
    if sig == 0 || sig >= 32 || ((sig == SIGKILL || sig == SIGSTOP) && act != 0) {
        return Ret::Err(22);
    }
    let new = (act != 0).then(|| Action {
        handler: rd64(act),
        tramp: rd64(act + 8),
        mask: rd32(act + 16) & !UNMASKABLE,
        flags: rd32(act + 20),
    });
    let old = with(|s| {
        let old = s.actions[sig as usize];
        if let Some(n) = new {
            s.actions[sig as usize] = n;
            // setting SIG_IGN discards what is pending
            if n.handler == 1 || (n.handler == 0 && default_ignores(sig)) {
                let mut gone = (s.process_pending & bit(sig) != 0) as u32;
                s.process_pending &= !bit(sig);
                for t in s.threads.values() {
                    gone +=
                        (t.pending.fetch_and(!bit(sig), Ordering::Relaxed) & bit(sig) != 0) as u32;
                }
                ANY_PENDING.fetch_sub(gone, Ordering::Release);
            }
        }
        old
    });
    if oact != 0 {
        wr64(oact, old.handler);
        wr32(oact + 8, old.mask);
        wr32(oact + 12, old.flags);
    }
    Ret::Ok(0)
}

/// sigprocmask / __pthread_sigmask(how, set, oset); how 1 BLOCK, 2 UNBLOCK, 3 SETMASK
pub fn sigmask(a: &[u64; 8]) -> Ret {
    let (how, set, oset) = (a[0], a[1], a[2]);
    let t = me();
    let old = t.mask.load(Ordering::Relaxed);
    if set != 0 {
        let v = rd32(set);
        let new = match how {
            1 => old | v,
            2 => old & !v,
            3 => v,
            _ => return Ret::Err(22),
        };
        t.mask.store(new & !UNMASKABLE, Ordering::Relaxed);
    }
    if oset != 0 {
        wr32(oset, old);
    }
    Ret::Ok(0)
}

/// sigpending(set)
pub fn sigpending(a: &[u64; 8]) -> Ret {
    let t = me();
    let p = t.pending.load(Ordering::Relaxed) | with(|s| s.process_pending);
    if a[0] != 0 {
        wr32(a[0], p);
    }
    Ret::Ok(0)
}

/// __sigsuspend(mask): wait with `mask` for a signal the thread takes, then
/// EINTR; the handler's sigreturn puts the caller's mask back.
pub fn sigsuspend(a: &[u64; 8]) -> Ret {
    let t = me();
    let old = t.mask.swap((a[0] as u32) & !UNMASKABLE, Ordering::Relaxed);
    *t.suspended.lock().unwrap() = Some(old);
    let mut g = STATE.lock().unwrap();
    loop {
        drop(g);
        if interrupted() {
            break;
        }
        g = STATE.lock().unwrap();
        g = CV
            .wait_timeout(g, std::time::Duration::from_millis(100))
            .unwrap()
            .0;
    }
    Ret::Err(EINTR as i32)
}

/// sigaltstack(ss, oss): stack_t { void *ss_sp; size_t ss_size; int ss_flags }
pub fn sigaltstack(a: &[u64; 8]) -> Ret {
    let t = me();
    let mut alt = t.alt.lock().unwrap();
    if a[1] != 0 {
        wr64(a[1], alt.0);
        wr64(a[1] + 8, alt.1);
        wr32(a[1] + 16, if alt.0 == 0 { SS_DISABLE } else { alt.2 });
    }
    if a[0] != 0 {
        let (sp, size, flags) = (rd64(a[0]), rd64(a[0] + 8), rd32(a[0] + 16));
        *alt = if flags & SS_DISABLE != 0 {
            (0, 0, SS_DISABLE)
        } else {
            (sp, size, 0)
        };
    }
    Ret::Ok(0)
}

/// kill(pid, sig) for this process; others are the caller's business.
pub fn kill_self(sig: u32) -> Ret {
    if sig >= 32 {
        return Ret::Err(22);
    }
    if sig != 0 {
        // the calling thread takes it if it can
        let t = me();
        if t.mask.load(Ordering::Relaxed) & bit(sig) == 0 {
            post(Some(super::mach::thread_port()), sig);
        } else {
            post(None, sig);
        }
    }
    Ret::Ok(0)
}

/// __pthread_kill(thread port, sig)
pub fn pthread_kill(port: u32, sig: u32) -> Ret {
    if sig >= 32 {
        return Ret::Err(22);
    }
    if sig != 0 {
        post(Some(port), sig);
    }
    Ret::Ok(0)
}

fn rd_timeval(p: u64) -> std::time::Duration {
    std::time::Duration::from_secs(rd64(p)) + std::time::Duration::from_micros(rd32(p + 8) as u64)
}

fn wr_timeval(p: u64, d: std::time::Duration) {
    wr64(p, d.as_secs());
    wr32(p + 8, d.subsec_micros());
    wr32(p + 12, 0);
}

/// setitimer(which, new, old) / getitimer(which, cur): ITIMER_REAL only;
/// itimerval is two timevals { long tv_sec; int tv_usec } (16 bytes each).
pub fn itimer(set: bool, a: &[u64; 8]) -> Ret {
    if a[0] != 0 {
        // ITIMER_VIRTUAL / ITIMER_PROF: accepted, never fire
        if !set && a[1] != 0 {
            wr_bytes(a[1], &[0u8; 32]);
        }
        if set && a[2] != 0 {
            wr_bytes(a[2], &[0u8; 32]);
        }
        return Ret::Ok(0);
    }
    let out = if set { a[2] } else { a[1] };
    let now = std::time::Instant::now();
    with(|s| {
        if out != 0 {
            wr_timeval(out, s.itimer.interval);
            wr_timeval(
                out + 16,
                s.itimer.deadline.map_or(std::time::Duration::ZERO, |d| {
                    d.saturating_duration_since(now)
                }),
            );
        }
        if set && a[1] != 0 {
            let interval = rd_timeval(a[1]);
            let value = rd_timeval(a[1] + 16);
            s.itimer.interval = interval;
            s.itimer.deadline = (!value.is_zero()).then(|| now + value);
        }
    });
    if set {
        super::kq::timers_changed();
    }
    Ret::Ok(0)
}

/// From the kqueue service thread: fire a due ITIMER_REAL; the time until
/// the next one.
pub fn tick() -> Option<std::time::Duration> {
    let now = std::time::Instant::now();
    let fire = with(|s| match s.itimer.deadline {
        Some(d) if now >= d => {
            s.itimer.deadline = (!s.itimer.interval.is_zero()).then(|| now + s.itimer.interval);
            true
        }
        _ => false,
    });
    if fire {
        post(None, SIGALRM);
    }
    let g = STATE.lock().unwrap();
    g.as_ref()?
        .itimer
        .deadline
        .map(|d| d.saturating_duration_since(now))
}

// ---- delivery ----

/// Where the guest's registers are while a call is served.
pub enum Ctx {
    /// a Linux signal frame (SIGSYS trap, or a host signal in guest code);
    /// `next` is where the guest continues
    Linux,
    /// the direct-call context at x18 (direct.rs)
    Direct(u64),
}

/// Registers a call started with, for restarting it.
#[derive(Clone, Copy, Default)]
pub struct Entry {
    pub x: [u64; 9],
    pub x16: u64,
}

impl Entry {
    pub fn of(frame: &Frame) -> Entry {
        let mut e = Entry {
            x16: frame.x(16),
            ..Default::default()
        };
        for i in 0..9 {
            e.x[i] = frame.x(i);
        }
        e
    }
}

const MC_SIZE: u64 = 808; // __darwin_mcontext64: es 16, ss 272, ns 520
const UC_SIZE: u64 = 56; // __darwin_ucontext
const SI_SIZE: u64 = 104; // __siginfo

/// FP/SIMD of the frame: 32 q registers, fpsr, fpcr.
#[cfg(target_arch = "aarch64")]
fn fp_regs(frame: &Frame, ctx: &Ctx) -> Option<(u64, u64)> {
    match ctx {
        Ctx::Direct(x18) => Some((x18 + 0x300, 0)), // q at +0, fpcr +512, fpsr +520
        Ctx::Linux => {
            // the first __reserved record is the fpsimd_context
            let base = frame.0 as u64 + 464;
            (rd32(base) == 0x4650_8001).then_some((base + 16, 1))
        }
    }
}

/// Under xjit (x86_64) the translator's frame has no Linux signal frame
/// layout yet: signals stay pending there (trap_xjit.rs would need FP/flag
/// accessors).
#[cfg(not(target_arch = "aarch64"))]
pub fn deliver(_frame: &mut Frame, _ctx: Ctx, _entry: Option<Entry>, _interrupted_call: bool) {}

#[cfg(not(target_arch = "aarch64"))]
pub fn sigreturn(_a: &[u64; 8], _frame: &mut Frame) -> Ret {
    Ret::Err(45)
}

/// Deliver the next signal the thread takes, if any, before it returns to
/// guest code. `result_eintr`: the call came back with EINTR (or
/// MACH_RCV_INTERRUPTED) because a signal arrived, so it may restart.
#[cfg(target_arch = "aarch64")]
pub fn deliver(frame: &mut Frame, ctx: Ctx, entry: Option<Entry>, interrupted_call: bool) {
    let Some(t) = existing() else {
        return;
    };
    let Some((sig, act)) = take(&t) else {
        return;
    };
    if act.handler == 0 {
        // default action: end the process with the signal's status
        super::log(&format!("signal {sig}: default action, exiting"));
        super::exit(128 + to_linux(sig) as i32);
    }
    // the guest's state at the point it continues
    let (mut pc, mut x17, mut x30) = (frame.pc(), frame.x(17), frame.x(30));
    if let Ctx::Direct(x18) = ctx {
        // the island returns to `site + 4`: its `b` at +24 says where
        let island = frame.pc() - 16;
        let insn = rd32(island + 24);
        let off = (((insn & 0x03ff_ffff) << 6) as i32 >> 6) as i64 * 4;
        pc = (island as i64 + 24 + off) as u64;
        x17 = rd64(x18 + 16);
        x30 = rd64(x18 + 24);
    }
    let mut regs: [u64; 31] = std::array::from_fn(|i| frame.x(i));
    regs[17] = x17;
    regs[30] = x30;
    // an interrupted call restarts with SA_RESTART (an interrupted mach_msg
    // returns MACH_RCV_INTERRUPTED and libsystem retries the receive)
    let restart = interrupted_call && entry.is_some() && act.flags & SA_RESTART != 0;
    if restart {
        let e = entry.unwrap();
        regs[..9].copy_from_slice(&e.x);
        regs[16] = e.x16;
        pc -= 4; // the svc (or the branch to its island)
    }
    // the stack: the alternate one if asked and not already on it
    let sp_now = frame.sp();
    let (alt_sp, alt_size, alt_flags) = *t.alt.lock().unwrap();
    let on_alt = alt_sp != 0 && sp_now >= alt_sp && sp_now < alt_sp + alt_size;
    let mut sp =
        if act.flags & SA_ONSTACK != 0 && alt_sp != 0 && alt_flags & SS_DISABLE == 0 && !on_alt {
            alt_sp + alt_size
        } else {
            sp_now - 128 // skip the red zone
        };
    sp &= !15;
    let mc = (sp - MC_SIZE) & !15;
    let uc = (mc - UC_SIZE) & !15;
    let si = (uc - SI_SIZE) & !15;
    sp = si & !15;
    // mcontext64: exception state, thread state, neon state
    wr_bytes(mc, &[0u8; 16]);
    for (i, v) in regs.iter().enumerate().take(29) {
        wr64(mc + 16 + i as u64 * 8, *v);
    }
    wr64(mc + 16 + 29 * 8, regs[29]); // fp
    wr64(mc + 16 + 30 * 8, regs[30]); // lr
    wr64(mc + 16 + 31 * 8, sp_now); // sp
    wr64(mc + 16 + 32 * 8, pc);
    let nzcv = match ctx {
        Ctx::Direct(x18) => rd64(x18 + 0x100 + 448),
        Ctx::Linux => frame.pstate(),
    };
    wr32(mc + 16 + 33 * 8, nzcv as u32);
    wr32(mc + 16 + 33 * 8 + 4, 0);
    let ns = mc + 16 + 272;
    match fp_regs(frame, &ctx) {
        Some((q, 0)) => {
            wr_bytes(ns, super::rd_bytes(q, 512));
            wr32(ns + 512, rd64(q + 520) as u32); // fpsr
            wr32(ns + 516, rd64(q + 512) as u32); // fpcr
        }
        Some((q, _)) => {
            let base = q - 16;
            wr_bytes(ns, super::rd_bytes(q, 512));
            wr32(ns + 512, rd32(base + 8)); // fpsr
            wr32(ns + 516, rd32(base + 12)); // fpcr
        }
        None => wr_bytes(ns, &[0u8; 520]),
    }
    // ucontext
    let saved_mask = t
        .suspended
        .lock()
        .unwrap()
        .take()
        .unwrap_or(t.mask.load(Ordering::Relaxed));
    wr32(uc, on_alt as u32 * SS_ONSTACK);
    wr32(uc + 4, saved_mask);
    wr64(uc + 8, alt_sp);
    wr64(uc + 16, alt_size);
    wr32(
        uc + 24,
        if alt_sp == 0 {
            SS_DISABLE
        } else {
            alt_flags | if on_alt { SS_ONSTACK } else { 0 }
        },
    );
    wr32(uc + 28, 0);
    wr64(uc + 32, 0); // uc_link
    wr64(uc + 40, MC_SIZE);
    wr64(uc + 48, mc);
    // siginfo: signo, errno, code, pid, uid, status, addr, value, band
    wr_bytes(si, &[0u8; SI_SIZE as usize]);
    wr32(si, sig);
    wr32(si + 12, unsafe { sys::getpid() } as u32);
    wr32(
        si + 16,
        super::sys::call(sys::nr::GETUID, [0; 6]).unwrap_or(0) as u32,
    );
    // the handler runs with the action's mask (and the signal itself)
    let mut m = saved_mask | act.mask;
    if act.flags & SA_NODEFER == 0 {
        m |= bit(sig);
    }
    t.mask.store(m & !UNMASKABLE, Ordering::Relaxed);
    // enter the trampoline
    let args = [
        act.handler,
        if act.flags & SA_SIGINFO != 0 {
            UC_FLAVOR
        } else {
            UC_TRAD
        },
        sig as u64,
        si,
        uc,
        uc ^ TOKEN,
    ];
    for (i, v) in args.iter().enumerate() {
        frame.set_x(i, *v);
    }
    frame.set_sp(sp);
    match ctx {
        Ctx::Linux => frame.set_pc(act.tramp),
        Ctx::Direct(x18) => {
            // the entry stub returns through [x18 + 32] with x17 = FLAG;
            // straight to the trampoline instead of the island
            wr64(x18 + 32, act.tramp);
            wr64(x18 + 40, 0); // FLAG: fast path
        }
    }
}

/// XNU's per-process sigreturn token (uctx ^ token must come back).
const TOKEN: u64 = 0x05ab_1e51_67e7;

/// sigreturn(uctx, infostyle, token): the registers, FP/SIMD state and mask
/// from the guest's mcontext. Always a Linux frame (direct mode traps it).
#[cfg(target_arch = "aarch64")]
pub fn sigreturn(a: &[u64; 8], frame: &mut Frame) -> Ret {
    let uc = a[0];
    if uc == 0 {
        return Ret::Err(22);
    }
    if a[1] == 0x4000_0000 || a[1] == 0x8000_0000 {
        // UC_SET_ALT_STACK / UC_RESET_ALT_STACK: only the stack state
        return Ret::Ok(0);
    }
    let t = me();
    let mc = rd64(uc + 48);
    for i in 0..29 {
        frame.set_x(i, rd64(mc + 16 + i as u64 * 8));
    }
    frame.set_x(29, rd64(mc + 16 + 29 * 8));
    frame.set_x(30, rd64(mc + 16 + 30 * 8));
    frame.set_sp(rd64(mc + 16 + 31 * 8));
    frame.set_pc(rd64(mc + 16 + 32 * 8));
    let nzcv = rd32(mc + 16 + 33 * 8) as u64 & 0xf000_0000;
    let p = unsafe { &mut *(frame.0.add(448) as *mut u64) };
    *p = (*p & !0xf000_0000) | nzcv;
    let ns = mc + 16 + 272;
    let base = frame.0 as u64 + 464;
    if rd32(base) == 0x4650_8001 {
        wr_bytes(base + 16, super::rd_bytes(ns, 512));
        wr32(base + 8, rd32(ns + 512));
        wr32(base + 12, rd32(ns + 516));
    }
    t.mask.store(rd32(uc + 4) & !UNMASKABLE, Ordering::Relaxed);
    Ret::Frame
}

/// The guest thread with this port exits.
pub fn thread_exit(port: u32) {
    with(|s| {
        if let Some(t) = s.threads.remove(&port) {
            // what was pending for it goes to the process
            let p = t.pending.load(Ordering::Relaxed);
            let dup = (p & s.process_pending).count_ones();
            s.process_pending |= p;
            ANY_PENDING.fetch_sub(dup, Ordering::Release);
        }
    });
}
