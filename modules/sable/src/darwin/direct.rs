//! Direct guest calls (the default; SABLE_TRAP=signal turns them off):
//! Phase 2's entry without a signal
//! (docs/sandboxing.md, 7.2).
//!
//! Today every guest `svc #0x80` reaches Sable as a seccomp SIGSYS, which on
//! Graviton4 costs about 1.1 µs, mostly the kernel building and restoring the
//! signal frame. In direct mode Sable rewrites each `svc #0x80` it maps (in
//! its own libsystem images, the helper and agent stubs, any image within
//! branch reach) into a branch to a per-site *island*:
//!
//! ```text
//!  0  str  x17, [x18, #S17]      save the two registers the island uses
//!  4  str  x30, [x18, #S30]
//!  8  ldr  x17, [x18, #ENTRY]    sable_direct_entry
//! 12  blr  x17
//! 16  ldr  x30, [x18, #S30]      fast path: the call is done
//! 20  ldr  x17, [x18, #S17]
//! 24  b    site + 4
//! 28  ldr  x30, [x18, #S30]      slow path: calls that rewrite the whole
//! 32  ldr  x17, [x18, #S17]      frame (workqueue park, sigreturn, thread
//! 36  svc  #0x80                 exit) still trap, from guest memory
//! 40  b    site + 4
//! ```
//!
//! x18 holds this thread's context: the base of its alternate signal stack
//! (trap.rs), whose first word is already the host thread pointer. Apple's
//! arm64 ABI reserves x18 for the platform, so guest code never touches it;
//! Sable sets it when it enters guest code. `sable_direct_entry` saves the
//! guest's registers (general, FP/SIMD, flags) into a frame image laid out like
//! a signal frame, switches to the host thread pointer and the alternate stack,
//! and calls the same `dispatch` the SIGSYS handler calls. Nothing in the
//! Darwin personality changes.
//!
//! Islands live on fresh private pages inside a window reserved at launch
//! (`init`): each batch is written while the pages are RW, then made RX, and
//! only then are the sites rewritten, so no page is ever writable and
//! executable, and a page is never written once it can run. Forked zygote
//! children get their own copy of everything. Sites out of reach of the
//! window (the shared cache's single `svc`, a main executable mapped far
//! away) keep the trap.

use super::sys;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);
/// SABLE_TRAP=doorbell (Phase 2 step 2): calls are served on a paired server
/// thread through the context's slot, not on the guest thread.
static DOORBELL: AtomicBool = AtomicBool::new(false);
pub static REWRITTEN: AtomicU64 = AtomicU64::new(0);
pub static OUT_OF_REACH: AtomicU64 = AtomicU64::new(0);

/// Context layout, from the alternate stack's base (x18).
pub const ENTRY: u64 = 8;
const S17: u64 = 16;
const S30: u64 = 24;
const FRAME: u64 = 0x100;
const GTP: u64 = 48;
const FLAG: u64 = 40;
/// Doorbell slot: state word (0 idle, 1 request, 2 reply, 3 quit), whether a
/// server exists, and the guest thread's record for the server to serve.
const STATE: u64 = 56;
const SERVER: u64 = 64;
const REC: u64 = 72;
/// Where the kernel's alternate stack starts, above the context.
pub const STACK_FROM: u64 = 0x1000;

const SVC: u32 = 0xD400_1001;
const ISLAND: u64 = 48;
const WINDOW: u64 = 16 << 20;
const REACH: i64 = 120 << 20;

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

struct Window {
    start: u64,
    next: u64,
}

static WIN: Mutex<Window> = Mutex::new(Window { start: 0, next: 0 });

core::arch::global_asm!(
    r#"
    .text
    .balign 16
    .globl sable_direct_entry
    .type sable_direct_entry, %function
// x18 = context, x30 = the island's return point, guest x17/x30 in S17/S30.
sable_direct_entry:
    str x30, [x18, #32]
    add x17, x18, #{frame}
    stp x0, x1, [x17, #184]
    stp x2, x3, [x17, #200]
    stp x4, x5, [x17, #216]
    stp x6, x7, [x17, #232]
    stp x8, x9, [x17, #248]
    stp x10, x11, [x17, #264]
    stp x12, x13, [x17, #280]
    stp x14, x15, [x17, #296]
    str x16, [x17, #312]
    ldr x16, [x18, #{s17}]
    str x16, [x17, #320]
    str x18, [x17, #328]
    stp x19, x20, [x17, #336]
    stp x21, x22, [x17, #352]
    stp x23, x24, [x17, #368]
    stp x25, x26, [x17, #384]
    stp x27, x28, [x17, #400]
    str x29, [x17, #416]
    ldr x16, [x18, #{s30}]
    str x16, [x17, #424]
    mov x16, sp
    str x16, [x17, #432]
    str x30, [x17, #440]
    mrs x16, nzcv
    str x16, [x17, #448]
    add x16, x18, #0x300
    stp q0, q1, [x16, #0]
    stp q2, q3, [x16, #32]
    stp q4, q5, [x16, #64]
    stp q6, q7, [x16, #96]
    stp q8, q9, [x16, #128]
    stp q10, q11, [x16, #160]
    stp q12, q13, [x16, #192]
    stp q14, q15, [x16, #224]
    stp q16, q17, [x16, #256]
    stp q18, q19, [x16, #288]
    stp q20, q21, [x16, #320]
    stp q22, q23, [x16, #352]
    stp q24, q25, [x16, #384]
    stp q26, q27, [x16, #416]
    stp q28, q29, [x16, #448]
    stp q30, q31, [x16, #480]
    mrs x0, fpcr
    str x0, [x16, #512]
    mrs x0, fpsr
    str x0, [x16, #520]
    mrs x0, tpidr_el0
    str x0, [x18, #{gtp}]
    ldr x0, [x18]
    msr tpidr_el0, x0
    mov x19, x18
    mov x0, #{alt}
    add x0, x18, x0
    mov sp, x0
    mov x0, x19
    bl sable_direct_rust
    mov x18, x19
    ldr x0, [x18, #{gtp}]
    msr tpidr_el0, x0
    add x16, x18, #0x300
    ldp q0, q1, [x16, #0]
    ldp q2, q3, [x16, #32]
    ldp q4, q5, [x16, #64]
    ldp q6, q7, [x16, #96]
    ldp q8, q9, [x16, #128]
    ldp q10, q11, [x16, #160]
    ldp q12, q13, [x16, #192]
    ldp q14, q15, [x16, #224]
    ldp q16, q17, [x16, #256]
    ldp q18, q19, [x16, #288]
    ldp q20, q21, [x16, #320]
    ldp q22, q23, [x16, #352]
    ldp q24, q25, [x16, #384]
    ldp q26, q27, [x16, #416]
    ldp q28, q29, [x16, #448]
    ldp q30, q31, [x16, #480]
    ldr x0, [x16, #512]
    msr fpcr, x0
    ldr x0, [x16, #520]
    msr fpsr, x0
    add x17, x18, #{frame}
    ldr x16, [x17, #448]
    msr nzcv, x16
    ldr x16, [x17, #432]
    mov sp, x16
    ldr x16, [x17, #320]
    str x16, [x18, #{s17}]
    ldr x16, [x17, #424]
    str x16, [x18, #{s30}]
    ldp x0, x1, [x17, #184]
    ldp x2, x3, [x17, #200]
    ldp x4, x5, [x17, #216]
    ldp x6, x7, [x17, #232]
    ldp x8, x9, [x17, #248]
    ldp x10, x11, [x17, #264]
    ldp x12, x13, [x17, #280]
    ldp x14, x15, [x17, #296]
    ldr x16, [x17, #312]
    ldp x19, x20, [x17, #336]
    ldp x21, x22, [x17, #352]
    ldp x23, x24, [x17, #368]
    ldp x25, x26, [x17, #384]
    ldp x27, x28, [x17, #400]
    ldr x29, [x17, #416]
    ldr x30, [x18, #32]
    ldr x17, [x18, #{flag}]
    cbz x17, 1f
    add x30, x30, #12
1:  ret
    .size sable_direct_entry, . - sable_direct_entry
"#,
    frame = const FRAME,
    s17 = const S17,
    s30 = const S30,
    gtp = const GTP,
    flag = const FLAG,
    alt = const super::trap::ALT_SIZE,
);

unsafe extern "C" {
    fn sable_direct_entry();
}

/// Whether `pc` is in the island window.
pub fn in_window(pc: u64) -> bool {
    let w = WIN.lock().unwrap();
    w.start != 0 && (w.start..w.start + WINDOW).contains(&pc)
}

pub fn entry_address() -> u64 {
    sable_direct_entry as *const () as u64
}

/// Calls whose handlers rewrite the whole frame (or never return to the
/// site) take the island's slow path: a real svc, trapped as before.
fn slow(x16: u64, x0: u64) -> bool {
    let n = if x16 == 0 { x0 } else { x16 };
    matches!(n, 184 | 361 | 368)
}

#[unsafe(no_mangle)]
extern "C" fn sable_direct_rust(ctx: u64) {
    let mut frame = super::trap::Frame((ctx + FRAME) as *mut u8);
    let wr = |off: u64, v: u64| unsafe { *((ctx + off) as *mut u64) = v };
    let rd = |off: u64| unsafe { *((ctx + off) as *const u64) };
    if slow(frame.x(16), frame.x(0)) {
        if DOORBELL.load(Ordering::Relaxed) && rd(SERVER) != 0 {
            let n = if frame.x(16) == 0 {
                frame.x(0)
            } else {
                frame.x(16)
            };
            if n == 361 {
                // the guest thread is about to exit: so does its server
                ring(ctx, 3);
                wr(SERVER, 0);
            }
        }
        wr(FLAG, 1);
        return;
    }
    wr(FLAG, 0);
    if DOORBELL.load(Ordering::Relaxed) {
        doorbell(ctx);
        return;
    }
    // a zeroed siginfo: no call address, so never a refused host call
    let mut info = [0u8; 128];
    let tp = super::dispatch(sys::SIGSYS, info.as_mut_ptr(), &mut frame, rd(GTP));
    wr(GTP, tp);
}

/// Reserve the island window (unless SABLE_TRAP=signal). Before any guest
/// image is mapped, so images land beside it.
pub fn init() {
    if std::env::var("SABLE_TRAP").as_deref() == Ok("signal") {
        return;
    }
    let Some(start) = super::mem::SPACE.lock().unwrap().reserve(WINDOW, 1 << 20) else {
        super::log("direct calls: no room for the island window; guest calls keep the trap");
        return;
    };
    *WIN.lock().unwrap() = Window { start, next: start };
    ENABLED.store(true, Ordering::Relaxed);
    if std::env::var("SABLE_TRAP").as_deref() == Ok("doorbell") {
        if super::zygote::serving() {
            // a template must be single-threaded at its fork point
            super::log("SABLE_TRAP=doorbell: not in a zygote template; direct calls instead");
        } else {
            DOORBELL.store(true, Ordering::Relaxed);
        }
    }
}

/// Rewrite the `svc #0x80` words of a freshly mapped (still writable)
/// executable range. Called from `mem::patch_exec`.
pub fn rewrite(addr: u64, len: u64) {
    if !enabled() || len > 64 << 20 {
        return;
    }
    let words = len / 4;
    let base = addr as *mut u32;
    let sites: Vec<u64> = (0..words)
        .filter(|&i| unsafe { *base.add(i as usize) } == SVC)
        .map(|i| addr + i * 4)
        .collect();
    if sites.is_empty() {
        return;
    }
    let mut win = WIN.lock().unwrap();
    let (lo, hi) = (win.start, win.start + WINDOW);
    let in_reach = |site: u64, island: u64| (island as i64 - site as i64).abs() < REACH;
    let reachable: Vec<u64> = sites
        .iter()
        .copied()
        .filter(|&s| in_reach(s, win.next) && in_reach(s, hi))
        .collect();
    OUT_OF_REACH.fetch_add((sites.len() - reachable.len()) as u64, Ordering::Relaxed);
    if reachable.is_empty() {
        return;
    }
    let bytes = super::mem::round_up(reachable.len() as u64 * ISLAND, super::mem::PAGE);
    if win.next + bytes > hi || win.next < lo {
        OUT_OF_REACH.fetch_add(reachable.len() as u64, Ordering::Relaxed);
        return;
    }
    let page = win.next;
    win.next += bytes;
    drop(win);
    // fresh pages: writable, filled, then executable; never both
    unsafe {
        if sys::mprotect(
            page as *mut c_void,
            bytes as usize,
            sys::PROT_READ | sys::PROT_WRITE,
        ) != 0
        {
            return;
        }
    }
    let str_ = |rt: u32, off: u64| 0xF900_0000 | ((off / 8) as u32) << 10 | 18 << 5 | rt;
    let ldr = |rt: u32, off: u64| 0xF940_0000 | ((off / 8) as u32) << 10 | 18 << 5 | rt;
    let b =
        |from: u64, to: u64| 0x1400_0000 | (((to as i64 - from as i64) / 4) as u32 & 0x03ff_ffff);
    for (k, &site) in reachable.iter().enumerate() {
        let isl = page + k as u64 * ISLAND;
        let code = [
            str_(17, S17),
            str_(30, S30),
            ldr(17, ENTRY),
            0xD63F_0220, // blr x17
            ldr(30, S30),
            ldr(17, S17),
            b(isl + 24, site + 4),
            ldr(30, S30),
            ldr(17, S17),
            SVC,
            b(isl + 40, site + 4),
            0xD503_201F, // nop
        ];
        for (j, w) in code.iter().enumerate() {
            unsafe { *((isl + j as u64 * 4) as *mut u32) = *w };
        }
    }
    unsafe {
        sys::mprotect(
            page as *mut c_void,
            bytes as usize,
            sys::PROT_READ | sys::PROT_EXEC,
        );
    }
    sys::flush_icache(page, bytes);
    for (k, &site) in reachable.iter().enumerate() {
        let isl = page + k as u64 * ISLAND;
        unsafe { *(site as *mut u32) = b(site, isl) };
        sys::flush_icache(site, 4);
    }
    REWRITTEN.fetch_add(reachable.len() as u64, Ordering::Relaxed);
}

/// With SABLE_TIMING=1, at exit: how many sites take the direct path.
pub fn report() {
    if enabled() && std::env::var("SABLE_TIMING").is_ok_and(|v| v == "1") {
        super::log(&format!(
            "direct calls: {} svc sites rewritten, {} out of reach",
            REWRITTEN.load(Ordering::Relaxed),
            OUT_OF_REACH.load(Ordering::Relaxed)
        ));
    }
}

// ---- Phase 2 step 2: the doorbell (SABLE_TRAP=doorbell) ----------------
//
// The guest thread posts its call (already saved in the context's frame
// image) by setting the slot's state word to 1, and waits for 2: it spins
// for up to SPIN_US, then sleeps on the word with a futex. Its server, a
// host thread made on the guest thread's first call and serving only it,
// waits the same way for 1, runs `dispatch` with the guest's record as its
// `cur()` (mod.rs SERVING), and answers with 2. Calls that rewrite the frame
// or end the thread keep the trap, on the guest thread itself. In one
// process for now; step 3 moves the servers into a supervisor process.

const SPIN_US: u64 = 20;
const FUTEX_WAIT_PRIVATE: u64 = 128;
const FUTEX_WAKE_PRIVATE: u64 = 129;

thread_local! {
    /// On a guest thread: a call is with its server right now.
    static SERVED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn word(ctx: u64) -> &'static std::sync::atomic::AtomicU32 {
    unsafe { &*((ctx + STATE) as *const std::sync::atomic::AtomicU32) }
}

fn ring(ctx: u64, v: u32) {
    word(ctx).store(v, Ordering::Release);
    unsafe {
        sys::raw(
            sys::nr::FUTEX,
            [ctx + STATE, FUTEX_WAKE_PRIVATE, 1, 0, 0, 0],
        )
    };
}

/// Wait until the slot holds `want` (or, for the server, 3).
fn wait_for(ctx: u64, want: u32) -> u32 {
    let w = word(ctx);
    let ticks = sys::cntfrq() * SPIN_US / 1_000_000;
    let t0 = sys::cntvct();
    loop {
        let v = w.load(Ordering::Acquire);
        if v == want || v == 3 {
            return v;
        }
        if sys::cntvct() - t0 < ticks {
            std::hint::spin_loop();
            continue;
        }
        unsafe {
            sys::raw(
                sys::nr::FUTEX,
                [ctx + STATE, FUTEX_WAIT_PRIVATE, v as u64, 0, 0, 0],
            )
        };
    }
}

fn doorbell(ctx: u64) {
    let rd = |off: u64| unsafe { *((ctx + off) as *const u64) };
    let wr = |off: u64, v: u64| unsafe { *((ctx + off) as *mut u64) = v };
    if rd(SERVER) == 0 {
        wr(REC, super::own_record() as u64);
        wr(SERVER, 1);
        word(ctx).store(0, Ordering::Relaxed);
        super::thread::spawn_host("sable.serve", move || serve(ctx));
    }
    SERVED.with(|s| s.set(ctx));
    ring(ctx, 1);
    wait_for(ctx, 2);
    word(ctx).store(0, Ordering::Relaxed);
    SERVED.with(|s| s.set(0));
}

fn serve(ctx: u64) {
    let rec = unsafe { *((ctx + REC) as *const u64) } as *const std::cell::RefCell<super::Thread>;
    super::SERVING.with(|s| s.set(rec));
    loop {
        if wait_for(ctx, 1) == 3 {
            return;
        }
        let mut frame = super::trap::Frame((ctx + FRAME) as *mut u8);
        let mut info = [0u8; 128];
        let gtp = unsafe { *((ctx + GTP) as *const u64) };
        let tp = super::dispatch(sys::SIGSYS, info.as_mut_ptr(), &mut frame, gtp);
        unsafe { *((ctx + GTP) as *mut u64) = tp };
        ring(ctx, 2);
    }
}

/// In a signal handler on a guest thread whose call a server is running:
/// that call (x16, pc, fp), so the handler leaves the record alone.
pub fn being_served() -> Option<(u64, u64, u64)> {
    let ctx = SERVED.with(|s| s.get());
    if ctx == 0 {
        return None;
    }
    let f = super::trap::Frame((ctx + FRAME) as *mut u8);
    Some((f.x(16), f.pc(), f.x(29)))
}
