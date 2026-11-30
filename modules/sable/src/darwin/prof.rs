//! Launch timing and a CPU sampling profiler, for finding where launch time goes.
//!
//! - `SABLE_TIMING=1` logs milestones (`[timing] +N ms name`) measured from
//!   the start of `sable sim` (or, in a zygote child, from the fork).
//! - `SABLE_PROFILE=FILE` samples every thread that uses CPU (`ITIMER_PROF`,
//!   1 kHz of process CPU time) and writes one line per sample to FILE when
//!   the first frame is presented or the process exits: `G pc` for guest
//!   code, `K x16 pc` for time spent in a Sable call made from guest pc,
//!   `H` for host-only threads. `scripts/sim-profile.py` turns it into a table.
//!   `SABLE_PROFILE_AFTER_LAUNCH=1` samples from the first frame to exit instead.

use super::sys;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

static START_NS: AtomicU64 = AtomicU64::new(0);
pub static TIMING: AtomicBool = AtomicBool::new(false);
static PROFILING: AtomicBool = AtomicBool::new(false);

const MAX: usize = 1 << 16;
/// Words per sample: kind and x16, pc, then return addresses.
const W: usize = 10;
static SAMPLES: [AtomicU64; MAX * W] = [const { AtomicU64::new(0) }; MAX * W];
static NEXT: AtomicUsize = AtomicUsize::new(0);
static DUMPED: AtomicBool = AtomicBool::new(false);

pub fn now_ns() -> u64 {
    let mut ts = [0i64; 2];
    unsafe {
        sys::raw(
            sys::nr::CLOCK_GETTIME,
            [1, ts.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
    };
    ts[0] as u64 * 1_000_000_000 + ts[1] as u64
}

/// Start the clock (and the profiler, if asked). Called at `sable sim` entry
/// and again in each zygote child.
pub fn start() {
    START_NS.store(now_ns(), Ordering::Relaxed);
    CPU0.store((cpu_ms() * 1e3) as u64, Ordering::Relaxed);
    TIMING.store(
        std::env::var("SABLE_TIMING").is_ok_and(|v| v == "1"),
        Ordering::Relaxed,
    );
}

/// Start sampling, if SABLE_PROFILE is set. Only after the SIGPROF handler is
/// installed (its default action ends the process).
pub fn arm() {
    if std::env::var_os("SABLE_PROFILE").is_some() {
        NEXT.store(0, Ordering::Relaxed);
        DUMPED.store(false, Ordering::Relaxed);
        PROFILING.store(true, Ordering::Relaxed);
        arm_thread();
    }
}

/// A CPU-time timer for the calling thread: SIGPROF to this thread after
/// every 1 ms it runs. Only once the thread has its alternate signal stack.
pub fn arm_thread() {
    if !PROFILING.load(Ordering::Relaxed) {
        return;
    }
    // struct sigevent: value, signo, notify = SIGEV_THREAD_ID, tid
    let mut ev = [0u8; 64];
    ev[8..12].copy_from_slice(&sys::SIGPROF.to_le_bytes());
    ev[12..16].copy_from_slice(&4i32.to_le_bytes());
    ev[16..20].copy_from_slice(&unsafe { sys::gettid() }.to_le_bytes());
    let mut id = 0i32;
    // CLOCK_THREAD_CPUTIME_ID
    let r = unsafe {
        sys::raw(
            sys::nr::TIMER_CREATE,
            [3, ev.as_ptr() as u64, &mut id as *mut i32 as u64, 0, 0, 0],
        )
    };
    if r != 0 {
        return;
    }
    let spec = [0i64, 1_000_000, 0, 1_000_000];
    unsafe {
        sys::raw(
            sys::nr::TIMER_SETTIME,
            [id as u64, 0, spec.as_ptr() as u64, 0, 0, 0],
        )
    };
}

pub fn elapsed_ms() -> f64 {
    (now_ns().saturating_sub(START_NS.load(Ordering::Relaxed))) as f64 / 1e6
}

/// CPU time of the whole process so far (all threads), ms.
pub fn cpu_ms() -> f64 {
    let mut ts = [0i64; 2];
    // CLOCK_PROCESS_CPUTIME_ID
    unsafe {
        sys::raw(
            sys::nr::CLOCK_GETTIME,
            [2, ts.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
    };
    (ts[0] as f64) * 1e3 + ts[1] as f64 / 1e6
}

pub fn mark(name: &str) {
    if TIMING.load(Ordering::Relaxed) {
        super::log(&format!(
            "[timing] +{:.1} ms {name} (cpu {:.1} ms)",
            elapsed_ms(),
            cpu_ms() - CPU0.load(Ordering::Relaxed) as f64 / 1e3
        ));
    }
}

/// Process CPU time at `start`, µs (a zygote child inherits the template's).
static CPU0: AtomicU64 = AtomicU64::new(0);

/// From the SIGPROF handler. `fp` is the guest frame pointer, walked only
/// while it stays inside `stack` (the thread's guest stack).
pub fn sample(pc: u64, call: Option<(u64, u64)>, guest: bool, fp: u64, stack: (u64, u64)) {
    if !PROFILING.load(Ordering::Relaxed) {
        return;
    }
    let i = NEXT.fetch_add(1, Ordering::Relaxed);
    if i >= MAX {
        return;
    }
    let (a, b) = match (guest, call) {
        (false, _) => (3u64 << 62, 0),
        (true, Some((x16, cpc))) => ((2u64 << 62) | (x16 & 0x3fff_ffff_ffff_ffff), cpc),
        (true, None) => (1u64 << 62, pc),
    };
    SAMPLES[i * W].store(a, Ordering::Relaxed);
    SAMPLES[i * W + 1].store(b, Ordering::Relaxed);
    // a thread from bsdthread_create knows only its stack top: bound the
    // walk to 8 MB below it, and only ever walk up the stack (a frame
    // pointer of 0, or one that goes down, ends the chain)
    let lo = if stack.0 == 0 {
        stack.1.saturating_sub(8 << 20)
    } else {
        stack.0
    };
    let mut fp = fp;
    for k in 2..W {
        let mut ret = 0;
        if fp != 0 && fp >= lo && fp + 16 <= stack.1 && fp.is_multiple_of(8) {
            ret = unsafe { *((fp + 8) as *const u64) };
            let next = unsafe { *(fp as *const u64) };
            fp = if next > fp { next } else { 0 };
        }
        SAMPLES[i * W + k].store(ret, Ordering::Relaxed);
    }
}

/// Write the samples so far (once).
/// At the first frame: write the launch profile, or with
/// `SABLE_PROFILE_AFTER_LAUNCH=1` drop the launch samples and keep sampling
/// until exit (for where a running app's time goes).
pub fn first_frame() {
    if std::env::var("SABLE_PROFILE_AFTER_LAUNCH").is_ok_and(|v| v == "1") {
        NEXT.store(0, Ordering::Relaxed);
    } else {
        dump("first frame");
    }
}

pub fn dump(why: &str) {
    if !PROFILING.load(Ordering::Relaxed) || DUMPED.swap(true, Ordering::SeqCst) {
        return;
    }
    let Ok(path) = std::env::var("SABLE_PROFILE") else {
        return;
    };
    let n = NEXT.load(Ordering::Relaxed).min(MAX);
    let mut out = format!("# {why} at +{:.1} ms, {n} samples\n", elapsed_ms());
    for i in 0..n {
        let a = SAMPLES[i * W].load(Ordering::Relaxed);
        let b = SAMPLES[i * W + 1].load(Ordering::Relaxed);
        let mut stack = String::new();
        for k in 2..W {
            let r = SAMPLES[i * W + k].load(Ordering::Relaxed);
            if r == 0 {
                break;
            }
            stack.push_str(&format!(
                " | {}",
                super::describe(r & 0x0000_ffff_ffff_ffff)
            ));
        }
        match a >> 62 {
            1 => out.push_str(&format!("G {}{stack}\n", super::describe(b))),
            2 => out.push_str(&format!(
                "K {} {}{stack}\n",
                (a << 2) as i64 >> 2,
                super::describe(b)
            )),
            3 => out.push_str("H\n"),
            _ => {}
        }
    }
    let _ = std::fs::write(&path, out);
}
