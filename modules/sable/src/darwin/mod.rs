//! Darwin kernel and host-dyld personality: runs unmodified iOS Simulator
//! binaries, with Apple's own simulator runtime (dyld_sim, the simulator dyld
//! shared cache: libSystem, libobjc, CoreFoundation, Foundation, ...), natively
//! on Linux arm64.
//!
//! Sable plays two roles the Mac normally plays for a simulator process:
//!  - the XNU kernel: BSD syscalls, Mach traps and messages, the commpage,
//!    pthread/workqueue thread creation, ulock/psynch, kqueue;
//!  - the macOS host dyld: it maps the main executable and `dyld_sim`, then
//!    calls `_dyld_sim_prepare` with the `SyscallHelpers` table dyld_sim
//!    expects from its host (see `helpers`).
//!
//! Guest code runs natively (see `trap` for how calls reach Sable). Every call
//! that is not implemented is logged with its number, name and caller; see
//! docs/real-runtime.md for the inventory.

#![allow(
    clippy::collapsible_if,
    clippy::type_complexity,
    clippy::needless_range_loop
)]

pub mod agent;
pub mod attrlist;
pub mod bplist;
pub mod bridge;
pub mod bsd;
pub mod cacheopt;
pub mod codesign;
pub mod commpage;
pub mod daemons;
#[cfg(target_arch = "aarch64")]
pub mod direct;
pub mod dyldcache;
pub mod helpers;
pub mod hostlibs;
pub mod kq;
pub mod kstats;
pub mod launchd;
pub mod loader;
pub mod mach;
pub mod mem;
pub mod names;
pub mod net;
pub mod ports;
pub mod prefetch;
pub mod prof;
pub mod services;
pub mod signal;
pub mod socket;
pub mod sys;
pub mod thread;
#[cfg(target_arch = "aarch64")]
pub mod trap;
/// x86-64: the same interface over xjit (guest code is translated).
#[cfg(target_arch = "x86_64")]
#[path = "trap_xjit.rs"]
pub mod trap;
pub mod zygote;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

/// Result of a kernel call, in Darwin terms.
pub enum Ret {
    /// BSD success: x0 (and x1), carry clear.
    Ok(u64),
    Ok2(u64, u64),
    /// BSD failure: x0 = Darwin errno, carry set.
    Err(i32),
    /// Mach trap / helper: plain x0, flags untouched.
    Raw(u64),
    /// The handler already rewrote the frame (thread entry, workqueue park).
    Frame,
}

pub struct Config {
    pub root: String,
    pub exe: String,
    pub trace: bool,
}

pub static CONFIG: OnceLock<Config> = OnceLock::new();
pub static TRACE: AtomicBool = AtomicBool::new(false);

pub fn config() -> &'static Config {
    CONFIG.get().expect("darwin config")
}

/// Per guest thread kernel state.
pub struct Thread {
    pub port: u32,
    pub tsd: u64,
    pub pthread: u64,
    pub linux_tid: i32,
    pub workq: bool,
    pub stack: (u64, u64),
    pub special_reply: u32,
    pub servicing: i64,
    pub in_call: bool,
    /// a workqueue thread running constrained work: its THREAD_QOS (0: not)
    pub wq_qos: u8,
    /// ... and it is blocked in a call (not counted as active)
    pub wq_blocked: bool,
    /// told to exit (WORKQ_EXIT_THREAD_NKEVENT); parking again means it did not
    pub wq_retiring: bool,
    pub manager: bool,
    pub call: u64,
    pub call_fp: u64,
    pub call_pc: u64,
}

thread_local! {
    pub static CUR: RefCell<Thread> = const { RefCell::new(Thread { port: 0, tsd: 0, pthread: 0, linux_tid: 0, workq: false, stack: (0, 0), special_reply: 0, servicing: 0, in_call: false, wq_qos: 0, wq_blocked: false, wq_retiring: false, manager: false, call: 0, call_fp: 0, call_pc: 0 }) };
}

thread_local! {
    /// The guest thread record this host thread is serving, when it is not
    /// its own: a doorbell server thread serves its guest thread's calls
    /// (direct.rs, SABLE_TRAP=doorbell). Null: this thread's own `CUR`.
    pub static SERVING: std::cell::Cell<*const RefCell<Thread>> =
        const { std::cell::Cell::new(std::ptr::null()) };
}

/// The record of the guest thread whose call this host thread is running.
pub fn cur<R>(f: impl FnOnce(&mut Thread) -> R) -> R {
    let p = SERVING.with(|s| s.get());
    if p.is_null() {
        CUR.with(|t| f(&mut t.borrow_mut()))
    } else {
        // SAFETY: a server serves one guest thread, which is blocked on the
        // doorbell (and never reads its record meanwhile) while it does
        f(&mut unsafe { &*p }.borrow_mut())
    }
}

/// As `cur`, but None when the record is already borrowed.
pub fn cur_try<R>(f: impl FnOnce(&Thread) -> R) -> Option<R> {
    let p = SERVING.with(|s| s.get());
    if p.is_null() {
        CUR.with(|t| t.try_borrow().ok().map(|t| f(&t)))
    } else {
        unsafe { &*p }.try_borrow().ok().map(|t| f(&t))
    }
}

/// This host thread's own record, for a server to serve.
pub fn own_record() -> *const RefCell<Thread> {
    CUR.with(|t| t as *const RefCell<Thread>)
}

/// In a signal handler on a guest thread: its record, unless a doorbell
/// server owns it right now (then the call being served, from direct.rs).
fn own_or_served<R>(
    f: impl FnOnce(&Thread) -> R,
    served: impl FnOnce((u64, u64, u64)) -> R,
) -> Option<R> {
    #[cfg(target_arch = "aarch64")]
    if let Some(s) = direct::being_served() {
        return Some(served(s));
    }
    let _ = &served;
    CUR.with(|t| t.try_borrow().ok().map(|t| f(&t)))
}

/// Inventory: (kind, number) -> (calls, implemented).
pub static INVENTORY: Mutex<BTreeMap<(&'static str, i64), (u64, bool)>> =
    Mutex::new(BTreeMap::new());

pub fn note(kind: &'static str, n: i64, implemented: bool) {
    let mut inv = INVENTORY.lock().unwrap();
    let e = inv.entry((kind, n)).or_insert((0, implemented));
    e.0 += 1;
    e.1 &= implemented;
}

pub fn log(msg: &str) {
    let line = format!("[sable {}] {msg}\n", unsafe { sys::gettid() });
    sys::write_all(2, line.as_bytes());
}

#[macro_export]
macro_rules! trace {
    ($($t:tt)*) => {
        if $crate::darwin::TRACE.load(std::sync::atomic::Ordering::Relaxed) {
            $crate::darwin::log(&format!($($t)*));
        }
    };
}

/// Describe a guest address as image+offset.
pub fn describe(addr: u64) -> String {
    // try_lock: this also runs from the fault handler, which may have
    // interrupted a holder of the lock
    let Ok(space) = mem::SPACE.try_lock() else {
        return format!("{addr:#x}");
    };
    match space.find(addr) {
        Some((start, r)) => match &r.path {
            Some(p) => {
                let name = p.rsplit('/').next().unwrap_or(p);
                format!("{addr:#x} ({name}+{:#x})", addr - start + r.file_off)
            }
            None => format!("{addr:#x} (anon {start:#x}+{:#x})", addr - start),
        },
        None => format!("{addr:#x}"),
    }
}

pub fn unimplemented(kind: &'static str, n: i64, name: &str, frame: &trap::Frame) {
    note(kind, n, false);
    log(&format!(
        "unimplemented {kind} {n} ({name}) x0={:#x} x1={:#x} x2={:#x} x3={:#x} from {} lr={}",
        frame.x(0),
        frame.x(1),
        frame.x(2),
        frame.x(3),
        describe(frame.pc() - 4),
        describe(frame.x(30))
    ));
}

static FAULTS: AtomicU32 = AtomicU32::new(0);

fn fault(sig: i32, info: *mut u8, frame: &mut trap::Frame) -> ! {
    let code = unsafe { *(info.add(8) as *const i32) };
    let addr = unsafe { *(info.add(16) as *const u64) };
    if FAULTS.fetch_add(1, Ordering::SeqCst) == 0 {
        let mut s = format!(
            "guest signal {sig} code {code} at pc={} addr={addr:#x} lr={} sp={:#x}\n",
            describe(frame.pc()),
            describe(frame.x(30)),
            frame.sp()
        );
        for i in 0..31 {
            s.push_str(&format!(
                "x{i}={:#x}{}",
                frame.x(i),
                if i % 4 == 3 { "\n" } else { " " }
            ));
        }
        // a few frames of fp chain
        let mut fp = frame.x(29);
        for _ in 0..24 {
            if fp == 0 || !fp.is_multiple_of(8) || !readable(fp) {
                break;
            }
            let ret = unsafe { *((fp + 8) as *const u64) };
            s.push_str(&format!("\n  frame {}", describe(ret)));
            fp = unsafe { *(fp as *const u64) };
        }
        // a fault in Sable's own code: one known address places its image
        // (addr2line offset = pc - this + nm address of darwin::fault)
        s.push_str(&format!(
            "\n  (sable: darwin::fault is at {:#x})",
            fault as *const () as usize
        ));
        log(&s);
        write_inventory();
    }
    zygote::report_exit(128 + sig);
    unsafe { sys::_exit(128 + sig) }
}

/// How many frames the watchdog prints (SABLE_WATCHDOG_DEPTH, default 40).
fn watchdog_depth() -> usize {
    std::env::var("SABLE_WATCHDOG_DEPTH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40)
}

/// Return addresses along the guest frame-pointer chain.
pub fn backtrace(mut fp: u64, depth: usize) -> String {
    let mut s = String::new();
    for _ in 0..depth {
        if fp == 0 || !fp.is_multiple_of(8) || !readable(fp) {
            break;
        }
        let ret = unsafe { *((fp + 8) as *const u64) };
        s.push_str(&format!("\n    at {}", describe(ret)));
        fp = unsafe { *(fp as *const u64) };
    }
    s
}

pub static TRACE_BT: AtomicBool = AtomicBool::new(false);
/// SABLE_BT_CALLS=-18,47,... : log a guest backtrace for these x16 values.
pub static BT_CALLS: OnceLock<Vec<i64>> = OnceLock::new();

fn readable(addr: u64) -> bool {
    let Ok(space) = mem::SPACE.try_lock() else {
        return false;
    };
    space.find(addr).is_some_and(|(_, r)| r.prot & 1 != 0)
}

/// Write the syscall/trap inventory if SABLE_INVENTORY names a file.
pub fn write_inventory() {
    let Ok(path) = std::env::var("SABLE_INVENTORY") else {
        return;
    };
    let inv = INVENTORY.lock().unwrap();
    let mut out = String::new();
    for ((kind, n), (count, ok)) in inv.iter() {
        let name = match *kind {
            "bsd" => names::bsd(*n as u64).to_string(),
            "mach" => names::mach(n.unsigned_abs()).to_string(),
            "mig" => mach::mig_name(*n as u32).to_string(),
            "helper" => helpers::NAMES
                .get(*n as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            "machdep" => "thread_set_tsd_base".into(),
            _ => String::new(),
        };
        out.push_str(&format!(
            "{kind}\t{n}\t{name}\t{count}\t{}\n",
            if *ok { "implemented" } else { "MISSING" }
        ));
    }
    for (name, count) in launchd::LOOKUPS.lock().unwrap().iter() {
        out.push_str(&format!("service\t0\t{name}\t{count}\tnot provided\n"));
    }
    let _ = std::fs::write(path, out);
}

pub fn exit(code: i32) -> ! {
    prof::dump("exit");
    #[cfg(target_arch = "aarch64")]
    direct::report();
    #[cfg(target_arch = "x86_64")]
    {
        crate::xjit::helper_report();
        trap::cache_flush();
    }
    zygote::report_exit(code);
    write_inventory();
    unsafe { sys::_exit(code) }
}

/// A host call the sandbox refused (confine/mod.rs): EPERM, logged.
fn refused(info: *mut u8, frame: &mut trap::Frame) -> bool {
    // SAFETY: info is the siginfo of the SIGSYS being handled
    let args = [frame.x(0), frame.x(1), frame.x(2)];
    unsafe { crate::confine::refused_host_call(info, args, |v| frame.set_x(0, v)) }
}

/// Called from the signal trampoline with host TLS restored. Returns the
/// thread pointer to restore for the guest.
pub fn dispatch(sig: i32, info: *mut u8, frame: &mut trap::Frame, guest_tp: u64) -> u64 {
    if sig == sys::SIGPROF {
        let st = own_or_served(
            |t| {
                (
                    t.port != 0,
                    t.in_call.then_some((t.call, t.call_pc)),
                    if t.in_call { t.call_fp } else { frame.x(29) },
                    t.stack,
                )
            },
            |(call, pc, fp)| (true, Some((call, pc)), fp, (0, 0)),
        )
        .unwrap_or((true, Some((0, 0)), 0, (0, 0)));
        prof::sample(frame.pc(), st.1, st.0, st.2, st.3);
        return guest_tp;
    }
    if sig == signal::SIG_INTERRUPT {
        // A guest signal for this thread. Interrupting guest code, it runs
        // now (the thread holds none of Sable's locks there). Interrupting
        // Sable (a call, or the way in or out of one), nothing here: a
        // blocking host call returns EINTR, waits poll for it, and the
        // call's exit delivers it. Either way the thread pointer stays.
        let in_call = CUR.with(|t| t.try_borrow().map(|t| t.in_call).unwrap_or(true));
        if !in_call && !host_code(frame.pc()) && !in_island(frame.pc()) {
            cur(|t| t.tsd = guest_tp);
            signal::deliver(frame, signal::Ctx::Linux, None, false);
        }
        return guest_tp;
    }
    if sig == sys::SIGUSR2 {
        // thread_get_state sample: guest registers, or the call this thread is blocked in
        let tid = unsafe { sys::gettid() };
        let blocked = own_or_served(
            |t| t.in_call.then_some((t.call_pc, t.call_fp)),
            |(_, pc, fp)| Some((pc, fp)),
        )
        .unwrap_or(None);
        let regs = match blocked {
            Some((pc, fp)) => (pc, 0, fp, 0),
            None => (frame.pc(), frame.sp(), frame.x(29), frame.x(30)),
        };
        thread::record_sample(tid, regs);
        return guest_tp;
    }
    if sig == sys::SIGUSR1 {
        // watchdog dump: guest state if interrupted in guest code, else the call it is blocked in
        let (in_call, call, cfp, cpc) = own_or_served(
            |t| (t.in_call, t.call, t.call_fp, t.call_pc),
            |(call, pc, fp)| (true, call, fp, pc),
        )
        .unwrap_or((true, 0, 0, 0));
        let s = if in_call {
            format!(
                "blocked in call x16={:#x} at {}{}",
                call,
                describe(cpc),
                backtrace(cfp, 40)
            )
        } else {
            format!(
                "running at {} lr={}{} (sable: darwin::fault is at {:#x})",
                describe(frame.pc()),
                describe(frame.x(30)),
                backtrace(frame.x(29), watchdog_depth()),
                fault as *const () as usize
            )
        };
        log(&format!("watchdog: {s}"));
        return guest_tp;
    }
    if sig == sys::SIGSYS && refused(info, frame) {
        return guest_tp;
    }
    cur(|t| t.tsd = guest_tp);
    if sig != sys::SIGSYS {
        fault(sig, info, frame);
    }
    if let Some(list) = BT_CALLS.get() {
        if list.contains(&(frame.x(16) as i64)) {
            log(&format!(
                "backtrace for call {}{}",
                frame.x(16) as i64,
                backtrace(frame.x(29), watchdog_depth())
            ));
        }
    }
    cur(|t| {
        t.in_call = true;
        t.call = frame.x(16);
        t.call_fp = frame.x(29);
        t.call_pc = frame.pc();
    });
    let x16 = frame.x(16);
    let entry = signal::Entry::of(frame);
    let blocking = thread::call_blocks(x16, frame.x(0));
    if blocking {
        thread::set_blocked(true);
    }
    let ret = if (agent::BASE..agent::BASE + 0x100).contains(&x16) {
        agent::call(x16 - agent::BASE, frame)
    } else if (helpers::BASE..helpers::BASE + 0x100).contains(&x16) {
        let i = (x16 - helpers::BASE) as usize;
        note("helper", i as i64, true);
        helpers::call(i, frame)
    } else if x16 == 0x8000_0000 {
        note("machdep", 2, true);
        match frame.x(3) {
            2 => {
                cur(|t| t.tsd = frame.x(0));
                Ret::Raw(0)
            }
            3 => Ret::Raw(cur(|t| t.tsd)),
            n => {
                log(&format!("unimplemented machdep call {n}"));
                Ret::Raw(0)
            }
        }
    } else if (x16 as i64) < 0 {
        mach::trap(-(x16 as i64) as u64, frame)
    } else if x16 == 0 {
        // indirect syscall(): number in x0, shift the arguments
        let n = frame.x(0);
        for i in 0..7 {
            let v = frame.x(i + 1);
            frame.set_x(i, v);
        }
        bsd::syscall(n, frame)
    } else {
        bsd::syscall(x16, frame)
    };
    let eintr = matches!(ret, Ret::Err(4));
    match ret {
        Ret::Ok(v) => {
            frame.set_x(0, v);
            frame.set_carry(false);
        }
        Ret::Ok2(a, b) => {
            frame.set_x(0, a);
            frame.set_x(1, b);
            frame.set_carry(false);
        }
        Ret::Err(e) => {
            frame.set_x(0, e as u64);
            frame.set_carry(true);
        }
        Ret::Raw(v) => frame.set_x(0, v),
        Ret::Frame => {}
    }
    if blocking {
        thread::set_blocked(false);
    }
    // a signal for this thread runs before the guest continues
    if x16 != 361 && signal::interrupted() {
        let ctx = call_ctx(frame);
        signal::deliver(frame, ctx, Some(entry), eintr);
    }
    cur(|t| {
        t.in_call = false;
        t.tsd
    })
}

/// Whether `pc` is in a direct-call island (aarch64 direct mode).
fn in_island(pc: u64) -> bool {
    #[cfg(target_arch = "aarch64")]
    return direct::in_window(pc);
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = pc;
        false
    }
}

/// Where this call's guest registers are: the direct-call context, or a
/// signal frame.
fn call_ctx(frame: &trap::Frame) -> signal::Ctx {
    #[cfg(target_arch = "aarch64")]
    {
        let base = trap::alt_base();
        if base != 0 && frame.0 as u64 == base + 0x100 {
            return signal::Ctx::Direct(base);
        }
    }
    let _ = frame;
    signal::Ctx::Linux
}

/// Whether `pc` is in Sable's own executable text.
fn host_code(pc: u64) -> bool {
    unsafe extern "C" {
        static __executable_start: u8;
        static etext: u8;
    }
    let (lo, hi) = unsafe {
        (
            &__executable_start as *const u8 as u64,
            &etext as *const u8 as u64,
        )
    };
    (lo..hi).contains(&pc)
}

/// Guest memory helpers. The guest shares our address space.
pub fn read_cstr(addr: u64) -> String {
    if addr == 0 {
        return String::new();
    }
    let p = addr as *const u8;
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 && n < 65536 {
        n += 1;
    }
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, n) }).into_owned()
}

pub fn rd32(addr: u64) -> u32 {
    unsafe { std::ptr::read_unaligned(addr as *const u32) }
}
pub fn rd64(addr: u64) -> u64 {
    unsafe { std::ptr::read_unaligned(addr as *const u64) }
}
pub fn wr32(addr: u64, v: u32) {
    unsafe { std::ptr::write_unaligned(addr as *mut u32, v) }
}
pub fn wr64(addr: u64, v: u64) {
    unsafe { std::ptr::write_unaligned(addr as *mut u64, v) }
}
pub fn wr_bytes(addr: u64, b: &[u8]) {
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), addr as *mut u8, b.len()) }
}
pub fn rd_bytes(addr: u64, len: usize) -> &'static [u8] {
    unsafe { std::slice::from_raw_parts(addr as *const u8, len) }
}

/// `sable sim [--root DIR] [--trace] EXE [ARGS...]`
pub fn main(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("--index-patches") {
        return mem::index_main(&args[1..]);
    }
    prof::start();
    // Large host buffers (a frame is 12.6 MB at 3x) come from mmap and go back
    // to the kernel when freed. With glibc's sliding threshold they land in
    // per-thread arenas instead, and each render thread kept one: about 140 MB
    // more private memory per instance after a while.
    unsafe {
        sys::mallopt(-3 /* M_MMAP_THRESHOLD */, 4 << 20)
    };
    let mut root = std::env::var("SABLE_SIM_ROOT").unwrap_or_default();
    let mut trace = std::env::var("SABLE_TRACE").is_ok_and(|v| v == "1");
    let mut agent_lib: Option<String> = None;
    let mut zygote_dir: Option<String> = None;
    let mut zygote_prewarm = false;
    // arguments a template is built from, and per-launch settings
    let mut template_args: Vec<String> = vec![];
    let mut broker: Option<String> = None;
    let mut broker_home: Option<String> = None;
    let mut bridge_fd: Option<u64> = None;
    let mut launch: Vec<(String, String)> = vec![];
    let mut i = 0;
    while i < args.len() {
        let per_launch = matches!(
            args[i].as_str(),
            "--frame-ring" | "--frame-notify" | "--frame-slots" | "--frames" | "--input"
        );
        if per_launch {
            let v = args.get(i + 1).cloned().unwrap_or_default();
            let abs = if v.starts_with('/') || args[i] == "--frame-slots" {
                v.clone()
            } else {
                std::env::current_dir()
                    .map(|d| d.join(&v).to_string_lossy().into_owned())
                    .unwrap_or(v.clone())
            };
            let k = match args[i].as_str() {
                "--frame-ring" => "ring",
                "--frame-notify" => "notify",
                "--frame-slots" => "slots",
                "--frames" => "frames",
                _ => "input",
            };
            launch.push((k.into(), abs));
        } else if args[i].starts_with("--")
            && !matches!(
                args[i].as_str(),
                "--zygote" | "--zygote-serve" | "--zygote-prewarm"
            )
        {
            template_args.push(args[i].clone());
            if matches!(args[i].as_str(), "--root" | "--device-type" | "--agent") {
                template_args.push(args.get(i + 1).cloned().unwrap_or_default());
            }
        }
        match args[i].as_str() {
            "--zygote-prewarm" => {
                // with --zygote: build the template if needed, launch nothing
                zygote_prewarm = true;
                i += 1;
            }
            "--zygote" => {
                // launch through a fork server for this app (darwin/zygote.rs)
                zygote_dir = args.get(i + 1).cloned();
                i += 2;
            }
            "--zygote-serve" => {
                *zygote::SERVE.lock().unwrap() = args.get(i + 1).cloned();
                i += 2;
            }
            "--root" => {
                root = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            "--broker" => {
                // the daemon broker (daemons.rs): --broker SOCKET --root R [--home DIR]
                broker = args.get(i + 1).cloned();
                i += 2;
            }
            "--home" => {
                broker_home = args.get(i + 1).cloned();
                i += 2;
            }
            "--bridge-fd" => {
                // a daemon: its client connections arrive on this descriptor
                bridge_fd = args.get(i + 1).and_then(|v| v.parse().ok());
                i += 2;
            }
            "--trace" => {
                trace = true;
                i += 1;
            }
            "--device-type" => {
                // a CoreSimulator device type (NAME.simdevicetype): MobileGestalt
                // answers come from its capabilities, as on the Simulator
                let dt = args.get(i + 1).cloned().unwrap_or_default();
                let caps = format!("{dt}/Contents/Resources/capabilities.plist");
                if !std::path::Path::new(&caps).is_file() {
                    eprintln!("sable sim: no device type capabilities at {caps}");
                    return 2;
                }
                unsafe { std::env::set_var("SIMCTL_CHILD_SIMULATOR_CAPABILITIES", &caps) };
                // what CoreSimulator puts in a device's environment: the model
                // (MobileGestalt derives the device class and idiom from it)
                // and the main screen
                let set = |k: &str, v: String| unsafe {
                    std::env::set_var(format!("SIMCTL_CHILD_{k}"), v)
                };
                let profile = bplist::read(&format!("{dt}/Contents/Resources/profile.plist"));
                if let Some(p) = &profile {
                    if let Some(m) = p.get("modelIdentifier").and_then(|v| v.as_str()) {
                        set("SIMULATOR_MODEL_IDENTIFIER", m.to_string());
                    }
                    if let Some(c) = p.get("productClass").and_then(|v| v.as_str()) {
                        set("SIMULATOR_PRODUCT_CLASS", c.to_string());
                    }
                }
                if let Some(dims) = bplist::read(&caps)
                    .as_ref()
                    .and_then(|c| c.get("capabilities"))
                    .and_then(|c| c.get("ScreenDimensionsCapability"))
                {
                    for (key, env) in [
                        ("main-screen-width", "SIMULATOR_MAINSCREEN_WIDTH"),
                        ("main-screen-height", "SIMULATOR_MAINSCREEN_HEIGHT"),
                    ] {
                        if let Some(v) = dims.get(key).and_then(|v| v.as_f64()) {
                            set(env, format!("{v:.0}"));
                        }
                    }
                    if let Some(v) = dims.get("main-screen-scale").and_then(|v| v.as_f64()) {
                        set("SIMULATOR_MAINSCREEN_SCALE", format!("{v:.6}"));
                    }
                }
                if let Some(name) = std::path::Path::new(&dt)
                    .file_stem()
                    .and_then(|n| n.to_str())
                {
                    set("SIMULATOR_DEVICE_NAME", name.to_string());
                }
                if profile.is_none() {
                    eprintln!(
                        "sable sim: {dt}: no readable profile.plist; the model stays an iPhone 18 Pro"
                    );
                }
                i += 2;
            }
            "--agent" | "--frame-ring" | "--frame-notify" | "--frame-slots" | "--frames"
            | "--input" => {
                let v = args.get(i + 1).cloned().unwrap_or_default();
                let mut g = agent::OPTIONS.lock().unwrap();
                let o = g.get_or_insert_with(|| agent::Options {
                    slots: 4,
                    ..Default::default()
                });
                match args[i].as_str() {
                    "--agent" => agent_lib = Some(v),
                    "--frame-ring" => o.ring = Some(v),
                    "--frame-notify" => o.notify = Some(v),
                    "--frame-slots" => o.slots = v.parse().unwrap_or(4),
                    "--frames" => o.frames = Some(v),
                    _ => o.input = Some(v),
                }
                i += 2;
            }
            _ => break,
        }
    }
    let rest = &args[i..];
    if let Some(sock) = broker {
        let home = broker_home.unwrap_or_else(|| format!("{sock}.home"));
        return daemons::broker(&sock, &root, &home);
    }
    template_args.extend(rest.iter().cloned());
    if let (Some(dir), false) = (&zygote_dir, rest.is_empty() || root.is_empty()) {
        if std::env::var("SABLE_TIMING").is_ok_and(|v| v == "1") {
            launch.push(("timing".into(), "1".into()));
        }
        if let Ok(p) = std::env::var("SABLE_PROFILE") {
            launch.push(("profile".into(), p));
        }
        if let Ok(v) = std::env::var("SABLE_EXIT_AFTER") {
            launch.push(("exit_after".into(), v));
        }
        let t0 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        launch.push(("t0_us".into(), t0.to_string()));
        // the data container is per launch: templates are shared across phones
        launch.push((
            "home".into(),
            std::env::var("SABLE_SIM_HOME").unwrap_or_else(|_| "/tmp/sable-sim-home".into()),
        ));
        if !zygote_prewarm {
            daemons::prepare(&root);
            if let Ok(sock) = std::env::var("SABLE_DAEMON_SOCK") {
                launch.push(("broker".into(), sock));
            }
        }
        return zygote::client(dir, &template_args, &launch, zygote_prewarm, &rest[0]);
    }
    if rest.is_empty() || root.is_empty() {
        eprintln!(
            "usage: sable sim --root RUNTIME_ROOT [--trace] [--device-type DIR.simdevicetype] [--agent DYLIB] [--frame-ring F --frame-notify FIFO [--frame-slots N] | --frames DIR] [--input FIFO] EXECUTABLE [ARGS...]"
        );
        return 2;
    }
    // system daemons: a broker of our own unless sabled gave us one; a
    // daemon serves the connections its broker hands it
    if bridge_fd.is_none() {
        daemons::prepare(&root);
        if !zygote::serving() {
            daemons::register_launch(unsafe { sys::getpid() } as u32, &rest[0]);
        }
    }
    if let Some(version) = daemons::start_time(unsafe { sys::getpid() } as u32) {
        mach::set_pid_version(version as u32);
    }
    // namespaces and cgroup need a single-threaded process (confine/mod.rs)
    prof::mark("sandbox: early layers");
    let _ = commpage::ncpus(); // reads the cgroup quota while /sys is still open
    if let Err(e) = crate::confine::early(crate::confine::network()) {
        eprintln!("sable sim: {e}");
        return 125;
    }
    prof::mark("sandbox: early layers done");
    if let Some(fd) = bridge_fd {
        daemons::serve_broker_fd(fd);
    }
    TRACE.store(trace, Ordering::Relaxed);
    if std::env::var("SABLE_SECURITY_TEST_LEAK").as_deref() == Ok("1") {
        // tests/sandbox.rs: the exploit fixture's stand-in for an info leak
        let addr = sys::syscall as *const () as usize;
        unsafe { std::env::set_var("SIMCTL_CHILD_SABLE_LEAK_SYSCALL", format!("{addr:#x}")) };
    }
    if let Some(lib) = agent_lib {
        // the guest environment is built from SIMCTL_CHILD_* (loader.rs)
        unsafe {
            std::env::set_var("SIMCTL_CHILD_DYLD_INSERT_LIBRARIES", lib);
            // tells the agent it can make Sable's agent calls
            std::env::set_var("SIMCTL_CHILD_SABLE_AGENT_HOST", "sable");
            // wall-clock start (µs since the epoch): the agent's launch timeline
            let t0 = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_micros());
            std::env::set_var("SIMCTL_CHILD_SABLE_T0_US", t0.to_string());
        }
    }
    TRACE_BT.store(std::env::var("SABLE_TRACE_BT").is_ok(), Ordering::Relaxed);
    if let Ok(v) = std::env::var("SABLE_BT_CALLS") {
        let _ = BT_CALLS.set(v.split(',').filter_map(|x| x.trim().parse().ok()).collect());
    }
    let template = zygote::serving();
    if let Some(secs) = std::env::var("SABLE_EXIT_AFTER")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|_| !template)
    {
        // for apps that never exit: stop after N seconds (inventory written), status 124
        thread::spawn_host("exit-after", move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            log(&format!("SABLE_EXIT_AFTER: stopping after {secs}s"));
            exit(124)
        });
    }
    if let Some(secs) = std::env::var("SABLE_KSTATS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|s| *s > 0 && !template)
    {
        kstats::start(secs);
    }
    if let Some(secs) = std::env::var("SABLE_MACH_STATS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        thread::spawn_host("mach-stats", move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(secs.max(1)));
                log(&mach::stats());
            }
        });
    }
    if let Some(secs) = std::env::var("SABLE_WATCHDOG")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|_| !template)
    {
        // SABLE_WATCHDOG_EVERY=1: dump again every SABLE_WATCHDOG seconds
        let every = std::env::var("SABLE_WATCHDOG_EVERY").is_ok_and(|v| v == "1");
        thread::spawn_host("watchdog", move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(secs.max(1)));
                let pid = unsafe { sys::getpid() };
                for tid in thread::guest_tids() {
                    unsafe {
                        sys::raw(
                            sys::nr::TGKILL,
                            [pid as u64, tid as u64, sys::SIGUSR1 as u64, 0, 0, 0],
                        )
                    };
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                if !every {
                    break;
                }
            }
        });
    }
    let _ = CONFIG.set(Config {
        root: root.clone(),
        exe: rest[0].clone(),
        trace,
    });
    match loader::launch(&root, rest) {
        Ok(never) => match never {},
        Err(e) => {
            eprintln!("sable sim: {e}");
            125
        }
    }
}
