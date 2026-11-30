//! Threads: pthread's kernel half (bsdthread_register/create/terminate), the
//! workqueue that libdispatch's root queues run on, ulock (os_unfair_lock,
//! dispatch_once) on Linux futexes, and __semwait_signal. Every guest thread
//! is a real host thread.

use super::trap::{self, Frame, GuestRegs};
use super::{Ret, mach, mem, rd64, sys, wr32, wr64};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

static THREAD_START: AtomicU64 = AtomicU64::new(0);
static WQ_START: AtomicU64 = AtomicU64::new(0);
static PTHREAD_SIZE: AtomicU64 = AtomicU64::new(0);
static TSD_OFFSET: AtomicU64 = AtomicU64::new(0);
static MACH_SELF_OFFSET: AtomicU64 = AtomicU64::new(0);

const PTH_DEFAULT_STACKSIZE: u64 = 512 * 1024;
const PTHREAD_T_OFFSET: u64 = 12 * 1024;

/// Pending workqueue requests: (upcall flags) and parked threads waiting for them.
/// A unit of workqueue work: upcall flags and, for kevent threads, the events.
struct Item {
    flags: u32,
    events: Vec<super::kq::Kev>,
    /// workloop id for WQ_FLAG_THREAD_WORKLOOP items (0 otherwise)
    kqid: i64,
}

/// The workqueue, after XNU's (bsd/pthread/pthread_workqueue.c, read for its
/// semantics):
/// - constrained requests (no overcommit, kevent, workloop, manager or
///   cooperative flag) are admitted only while fewer than ncpu constrained
///   threads at that QoS or above are active; threads blocked in a call do
///   not count (XNU counts only running threads), so admission cannot
///   deadlock on blocked workers. The rest wait in `held`;
/// - WQOPS_SHOULD_NARROW tells a constrained thread to return when the
///   active count at its QoS reaches ncpu;
/// - a thread idle for 5 s (500 ms when more than ncpu are idle) is retired,
///   keeping one idle thread.
struct Workq {
    /// admitted items waiting for a thread
    pending: std::collections::VecDeque<Item>,
    /// constrained items over the allowance, with when they arrived
    held: std::collections::VecDeque<(Item, std::time::Instant)>,
    idle: usize,
    total: usize,
    /// active (admitted and not blocked) constrained threads by THREAD_QOS
    active: [usize; 8],
}
static WQ: Mutex<Workq> = Mutex::new(Workq {
    pending: std::collections::VecDeque::new(),
    held: std::collections::VecDeque::new(),
    idle: 0,
    total: 0,
    active: [0; 8],
});
const WQ_IDLE_RETIRE: std::time::Duration = std::time::Duration::from_secs(5);
/// A held constrained item gets a thread anyway after this long (a worker
/// blocked somewhere Sable does not see as blocking must not stall it).
const WQ_STALL: std::time::Duration = std::time::Duration::from_millis(50);

/// The THREAD_QOS of a constrained item, 0 for others.
fn constrained_qos(flags: u32) -> usize {
    // OVERCOMMIT | KEVENT | EVENT_MANAGER | WORKLOOP | COOPERATIVE
    if flags & (0x0001_0000 | 0x0008_0000 | 0x0010_0000 | 0x0040_0000 | 0x0100_0000) != 0
        || flags & 0xfff == 0
    {
        0
    } else {
        ((flags & 0xfff) as usize).min(6)
    }
}

impl Workq {
    fn active_from(&self, qos: usize) -> usize {
        self.active[qos..].iter().sum()
    }
    fn allowance(&self, qos: usize) -> bool {
        self.active_from(qos) < super::commpage::ncpus() as usize
    }
    /// Hand an admitted item to an idle thread (one not already claimed by a
    /// pending item), or say a new thread is needed.
    fn place(&mut self, it: Item) -> Option<Item> {
        if self.idle > self.pending.len() {
            self.pending.push_back(it);
            None
        } else if self.total < WQ_MAX_THREADS {
            self.total += 1;
            Some(it)
        } else {
            self.pending.push_back(it);
            None
        }
    }
    /// Admit held items the allowance (or the stall window) lets through.
    fn admit(&mut self, spawn: &mut Vec<Item>) {
        let now = std::time::Instant::now();
        while let Some((it, at)) = self.held.front() {
            let q = constrained_qos(it.flags);
            if !self.allowance(q) && now.duration_since(*at) < WQ_STALL {
                break;
            }
            let (it, _) = self.held.pop_front().unwrap();
            self.active[q] += 1;
            spawn.extend(self.place(it));
        }
    }
}

/// For SABLE_KSTATS: workqueue threads, idle ones, active constrained ones by
/// QoS and held requests.
pub fn wq_stats() -> String {
    let wq = WQ.lock().unwrap();
    format!(
        "wq total {} idle {} pending {} held {} active {:?}",
        wq.total,
        wq.idle,
        wq.pending.len(),
        wq.held.len(),
        &wq.active[1..7]
    )
}

fn spawn_all(spawn: Vec<Item>) {
    for it in spawn {
        wq_new_thread(it);
    }
}

/// A Darwin call that can block for long (a receive, a wait, a sleep, I/O):
/// a constrained worker inside one does not count as active.
pub fn call_blocks(x16: u64, x0: u64) -> bool {
    match x16 as i64 {
        -31 | -47 => true, // mach_msg(2): may receive
        -41..=-36 => true, // semaphore waits
        0 => matches!(x0, 3 | 93 | 230 | 334 | 396 | 417 | 423),
        3 | 29 | 93 | 230 | 301 | 305 | 334 | 363 | 369 | 374 | 375 | 396 | 417 | 423 | 515
        | 544 => true,
        _ => false,
    }
}

/// The calling constrained worker enters (`true`) or leaves a blocking call.
pub fn set_blocked(blocked: bool) {
    let q = super::cur(|t| {
        if t.wq_qos == 0 || t.wq_blocked == blocked {
            return 0;
        }
        t.wq_blocked = blocked;
        t.wq_qos as usize
    });
    if q == 0 {
        return;
    }
    let mut spawn = Vec::new();
    {
        let mut wq = WQ.lock().unwrap();
        if blocked {
            wq.active[q] = wq.active[q].saturating_sub(1);
            wq.admit(&mut spawn);
        } else {
            wq.active[q] += 1;
        }
    }
    if !spawn.is_empty() {
        WQ_CV.notify_all();
        spawn_all(spawn);
    }
}

/// The calling worker stops running constrained work (it parks or retires).
fn constrained_done() {
    let q = super::cur(|t| {
        let q = t.wq_qos as usize;
        let was_blocked = t.wq_blocked;
        t.wq_qos = 0;
        t.wq_blocked = false;
        if was_blocked { 0 } else { q }
    });
    let mut spawn = Vec::new();
    {
        let mut wq = WQ.lock().unwrap();
        if q != 0 {
            wq.active[q] = wq.active[q].saturating_sub(1);
        }
        wq.admit(&mut spawn);
    }
    if !spawn.is_empty() {
        WQ_CV.notify_all();
        spawn_all(spawn);
    }
}

/// From the kqueue service thread: let stalled held items through.
/// Returns whether any are still held (the caller checks again soon).
pub fn wq_tick() -> bool {
    let mut spawn = Vec::new();
    let held = {
        let mut wq = WQ.lock().unwrap();
        if wq.held.is_empty() {
            return false;
        }
        wq.admit(&mut spawn);
        !wq.held.is_empty()
    };
    if !spawn.is_empty() {
        WQ_CV.notify_all();
        spawn_all(spawn);
    }
    held
}

/// WQOPS_SHOULD_NARROW(priority) for the calling thread (XNU: EINVAL unless a
/// constrained workqueue thread).
fn should_narrow(pp: u64) -> Ret {
    let (workq, mine, blocked) = super::cur(|t| (t.workq, t.wq_qos as usize, t.wq_blocked));
    if !workq || mine == 0 {
        return Ret::Err(22);
    }
    let q = qos_of(pp) as usize;
    let wq = WQ.lock().unwrap();
    let mut n = wq.active_from(q);
    if mine >= q && !blocked {
        n = n.saturating_sub(1); // not counting the caller
    }
    Ret::Ok((n >= super::commpage::ncpus() as usize) as u64)
}
static WQ_CV: Condvar = Condvar::new();
const WQ_MAX_THREADS: usize = 64;

static TIDS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// thread_get_state for another thread: interrupt it with SIGUSR2 and record
/// where its guest code is (or the call it is blocked in).
static SAMPLES: Mutex<Option<std::collections::HashMap<i32, (u64, u64, u64, u64)>>> =
    Mutex::new(None);
static SAMPLE_CV: Condvar = Condvar::new();

pub fn record_sample(tid: i32, regs: (u64, u64, u64, u64)) {
    let mut g = SAMPLES.lock().unwrap();
    g.get_or_insert_with(Default::default).insert(tid, regs);
    SAMPLE_CV.notify_all();
}

pub fn sample_pc(tid: i32) -> Option<(u64, u64, u64, u64)> {
    let me = super::cur(|t| t.linux_tid);
    if tid == me {
        return super::cur_try(|t| (t.call_pc, 0, t.call_fp, 0));
    }
    if let Some(m) = SAMPLES.lock().unwrap().as_mut() {
        m.remove(&tid);
    }
    let pid = unsafe { sys::getpid() };
    if unsafe {
        sys::raw(
            sys::nr::TGKILL,
            [pid as u64, tid as u64, sys::SIGUSR2 as u64, 0, 0, 0],
        )
    } != 0
    {
        return None;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    let mut g = SAMPLES.lock().unwrap();
    loop {
        if let Some(r) = g.as_mut().and_then(|m| m.remove(&tid)) {
            return Some(r);
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return None;
        }
        g = SAMPLE_CV.wait_timeout(g, deadline - now).unwrap().0;
    }
}

pub fn guest_tids() -> Vec<i32> {
    TIDS.lock().unwrap().clone()
}

/// In a forked child: only the calling (main) thread exists, with a new
/// Linux thread id.
pub fn after_fork() {
    trap::after_fork();
    let tid = unsafe { sys::gettid() };
    *TIDS.lock().unwrap() = vec![tid];
    super::cur(|t| t.linux_tid = tid);
    SAMPLES.lock().unwrap().take();
}

pub fn init_main(stack_lo: u64, stack_hi: u64) {
    TIDS.lock().unwrap().push(unsafe { sys::gettid() });
    super::cur(|t| {
        t.linux_tid = unsafe { sys::gettid() };
        t.stack = (stack_lo, stack_hi);
    });
    let _ = mach::thread_port();
}

/// Start a host thread that is not guest code (timers). It gets an alt stack
/// so a stray signal still lands in a valid handler.
pub fn spawn_host(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name(name.into())
        .stack_size(256 * 1024)
        .spawn(move || {
            trap::install_altstack();
            f();
        });
}

fn spawn_guest(regs: GuestRegs, port: u32, workq: bool, stack: (u64, u64), servicing: i64) {
    let r = std::thread::Builder::new()
        .name(if workq { "wq" } else { "pthread" }.into())
        .stack_size(256 * 1024)
        .spawn(move || guest_main(regs, port, workq, stack, servicing));
    if let Err(e) = r {
        super::log(&format!("cannot spawn thread: {e}"));
    }
}

fn guest_main(regs: GuestRegs, port: u32, workq: bool, stack: (u64, u64), servicing: i64) -> ! {
    trap::install_altstack();
    trap::unblock_all();
    TIDS.lock().unwrap().push(unsafe { sys::gettid() });
    super::cur(|t| {
        t.port = port;
        t.tsd = regs.tpidr;
        t.linux_tid = unsafe { sys::gettid() };
        t.workq = workq;
        t.stack = stack;
        t.pthread = regs.x[0];
        t.servicing = servicing;
        t.manager = regs.x[4] & 0x0010_0000 != 0;
    });
    set_thread_port_tid(port);
    trap::enter(&regs)
}

fn set_thread_port_tid(port: u32) {
    set_thread_port_tid_to(port, unsafe { sys::gettid() });
}

fn set_thread_port_tid_to(port: u32, linux_tid: i32) {
    if let Some(Some(mach::Port {
        kind: mach::Kind::Thread(tid),
        ..
    })) = mach::SPACE
        .lock()
        .unwrap()
        .as_mut()
        .map(|s| s.ports.get_mut(&port))
    {
        *tid = linux_tid;
    }
}

/// QoS bits of a pthread_priority_t -> THREAD_QOS value (1..6), default 4.
fn qos_of(pp: u64) -> u32 {
    let bits = ((pp >> 8) & 0x3fff) as u32;
    if bits == 0 {
        4
    } else {
        bits.trailing_zeros() + 1
    }
}

fn wq_flags(pp: u64) -> u32 {
    let mut f = 0x0004_0000 | 0x4000 | qos_of(pp).min(0xfff); // NEWSPI | PRIO_QOS | qos
    if pp & 0x8000_0000 != 0 {
        f |= 0x0001_0000; // OVERCOMMIT
    }
    f
}

const WQ_KEVENT_LIST_LEN: u64 = 16;
const WQ_KEVENT_DATA_SIZE: u64 = 32 * 1024;

/// Registers for entering `_pthread_wqthread` on a workqueue stack. Kevents
/// go in the list just below the pthread_t, like XNU's workq_kevent().
fn wq_regs(stackaddr: u64, port: u32, item: &Item) -> GuestRegs {
    let guard = mem::PAGE;
    let self_ = stackaddr + PTH_DEFAULT_STACKSIZE + guard + PTHREAD_T_OFFSET;
    let list = self_ - WQ_KEVENT_LIST_LEN * 72;
    let mut r = GuestRegs::default();
    r.x[0] = self_;
    r.x[1] = port as u64;
    r.x[2] = stackaddr + guard;
    r.x[3] = 0;
    r.x[4] = item.flags as u64 | 0x0020_0000; // TSD_BASE_SET
    r.x[5] = 0;
    if item.flags & 0x0008_0000 != 0 {
        for (i, e) in item.events.iter().enumerate() {
            super::wr_bytes(list + i as u64 * 72, &e.to_qos());
        }
        r.x[3] = if item.events.is_empty() { 0 } else { list };
        r.x[5] = item.events.len() as u64;
        // workloop threads find their kqueue id just before the kevent list
        wr64(list - 8, item.kqid as u64);
    }
    r.sp = (list - WQ_KEVENT_DATA_SIZE) & !0xf;
    r.pc = WQ_START.load(Ordering::Relaxed);
    r.tpidr = self_ + TSD_OFFSET.load(Ordering::Relaxed);
    r
}

fn wq_new_thread(item: Item) {
    let guard = mem::PAGE;
    let psize = mem::round_up(
        PTHREAD_SIZE.load(Ordering::Relaxed) + PTHREAD_T_OFFSET,
        mem::PAGE,
    );
    let alloc = guard + PTH_DEFAULT_STACKSIZE + psize;
    let Ok(stackaddr) = mem::map_anon(None, alloc, 3, mem::PAGE, 30) else {
        super::log("workq: cannot allocate a thread stack");
        return;
    };
    let _ = mem::protect(stackaddr, guard, 0);
    let port = mach::new_port(mach::Kind::Thread(0));
    let r = std::thread::Builder::new()
        .name("wq".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            // a workloop item is processed by the thread that runs it; if it
            // finds nothing, the new thread waits for other work first
            let item = match take(item, port).or_else(|| wait_item(port)) {
                Some(it) => it,
                None => {
                    // retired before it ever ran guest code
                    let _ = mem::unmap(stackaddr, alloc);
                    mach::destroy_port(port);
                    unsafe { sys::raw(sys::nr::EXIT, [0, 0, 0, 0, 0, 0]) };
                    unreachable!()
                }
            };
            crate::trace!("wq: new thread {port:#x} runs flags {:#x}", item.flags);
            if constrained_qos(item.flags) != 0 {
                let q = constrained_qos(item.flags) as u8;
                super::cur(|t| t.wq_qos = q);
            }
            let regs = wq_regs(stackaddr, port, &item);
            // the kernel stores the thread port in the TSD
            wr64(
                regs.tpidr + MACH_SELF_OFFSET.load(Ordering::Relaxed),
                port as u64,
            );
            guest_main(regs, port, true, (stackaddr, stackaddr + alloc), item.kqid)
        });
    if let Err(e) = r {
        super::log(&format!("cannot spawn thread: {e}"));
    }
}

/// A workqueue thread takes an item. Workloop items get their events now,
/// from the workloop itself (see kq::workloop_process); `None` if there is
/// nothing left to service.
fn take(item: Item, port: u32) -> Option<Item> {
    if item.kqid == 0 {
        return Some(item);
    }
    let events = super::kq::workloop_process(item.kqid, port);
    if events.is_empty() {
        return None;
    }
    let pp = events
        .iter()
        .map(|e| e.qos as u32 as u64)
        .max()
        .unwrap_or(0);
    Some(Item {
        flags: wq_flags(pp) | 0x0008_0000 | 0x0040_0000, // KEVENT | WORKLOOP
        events,
        kqid: item.kqid,
    })
}

/// Park as an idle workqueue thread until an item with work arrives, or
/// `None` when the thread is retired (idle too long).
fn wait_item(port: u32) -> Option<Item> {
    loop {
        let it = {
            let mut wq = WQ.lock().unwrap();
            wq.idle += 1;
            let mut since = std::time::Instant::now();
            loop {
                if let Some(f) = wq.pending.pop_front() {
                    wq.idle -= 1;
                    break f;
                }
                let ncpu = super::commpage::ncpus() as usize;
                let window = if wq.idle > ncpu {
                    WQ_IDLE_RETIRE / 10
                } else {
                    WQ_IDLE_RETIRE
                };
                let left = window.saturating_sub(since.elapsed());
                if left.is_zero() {
                    if wq.idle > 1 {
                        wq.idle -= 1;
                        wq.total -= 1;
                        return None;
                    }
                    since = std::time::Instant::now();
                    continue;
                }
                wq = WQ_CV.wait_timeout(wq, left).unwrap().0;
            }
        };
        if let Some(it) = take(it, port) {
            if constrained_qos(it.flags) != 0 {
                let q = constrained_qos(it.flags) as u8;
                super::cur(|t| {
                    t.wq_qos = q;
                    t.wq_blocked = false;
                });
            }
            return Some(it);
        }
    }
}

fn wq_submit(items: Vec<Item>) {
    let mut spawn = Vec::new();
    let mut held = false;
    {
        let mut wq = WQ.lock().unwrap();
        for it in items {
            let q = constrained_qos(it.flags);
            if q != 0 {
                if !wq.held.is_empty() || !wq.allowance(q) {
                    wq.held.push_back((it, std::time::Instant::now()));
                    held = true;
                    continue;
                }
                wq.active[q] += 1;
            }
            spawn.extend(wq.place(it));
        }
    }
    WQ_CV.notify_all();
    if held {
        super::kq::poke();
    }
    spawn_all(spawn);
}

/// WQOPS_QUEUE_REQTHREADS(2): `n` threads at priority `pp`; for the
/// cooperative pool (Swift concurrency) with WQ_FLAG_THREAD_COOPERATIVE, so
/// the thread drains the cooperative root queue. libdispatch counts every
/// requested thread (dgq_pending) and asks again only once all of them have
/// arrived: bringing up fewer than asked starved that root queue for good.
fn wq_request(n: u64, pp: u64, cooperative: bool) {
    let mut flags = wq_flags(pp);
    if cooperative {
        // a thread request is never both overcommit and cooperative
        flags = (flags & !0x0001_0000) | 0x0100_0000;
    }
    wq_submit(
        (0..n)
            .map(|_| Item {
                flags,
                events: vec![],
                kqid: 0,
            })
            .collect(),
    );
}

/// Hand ready kevents to a workqueue thread (the event manager or a kevent thread).
pub fn wq_deliver(events: Vec<super::kq::Kev>, manager: bool) {
    let flags = if manager {
        0x0004_0000 | 0x0008_0000 | 0x0010_0000 | 0x4000 | 4 // NEWSPI | KEVENT | EVENT_MANAGER | PRIO_QOS | default
    } else {
        let pp = events
            .iter()
            .map(|e| e.qos as u32 as u64)
            .max()
            .unwrap_or(0);
        wq_flags(pp) | 0x0008_0000
    };
    wq_submit(vec![Item {
        flags,
        events,
        kqid: 0,
    }]);
}

/// Bring up a servicer for a workloop; it takes the events when it runs.
pub fn wq_request_workloop(id: i64) {
    wq_submit(vec![Item {
        flags: 0x0008_0000 | 0x0040_0000, // KEVENT | WORKLOOP: the rest at pickup
        events: vec![],
        kqid: id,
    }]);
}

/// WQOPS_THREAD_RETURN: park until there is work, then re-enter _pthread_wqthread.
fn wq_park(frame: &mut Frame) -> Ret {
    super::kq::release_owner(super::cur(|t| t.port));
    if super::cur(|t| std::mem::take(&mut t.manager)) {
        super::kq::manager_done();
    }
    constrained_done();
    if super::cur(|t| std::mem::take(&mut t.wq_retiring)) {
        // a libpthread that does not know the exit signal parked instead
        WQ.lock().unwrap().total += 1;
    }
    let port = super::cur(|t| t.port);
    match wait_item(port) {
        Some(item) => wq_run(frame, item),
        None => {
            // retired: re-enter _pthread_wqthread with nkevents ==
            // WORKQ_EXIT_THREAD_NKEVENT (-1), as XNU's WQ_SETUP_EXIT_THREAD;
            // libpthread exits the thread (bsdthread_terminate)
            let item = Item {
                flags: 0x0004_0000 | 0x4000 | 4, // NEWSPI | PRIO_QOS | default
                events: vec![],
                kqid: 0,
            };
            let r = wq_run(frame, item);
            frame.set_x(5, -1i64 as u64);
            super::cur(|t| t.wq_retiring = true);
            r
        }
    }
}

/// Re-enter _pthread_wqthread on this workqueue thread with `item`.
fn wq_run(frame: &mut Frame, mut item: Item) -> Ret {
    item.flags |= 0x0002_0000; // REUSE
    let (port, stack_lo) = super::cur(|t| (t.port, t.stack.0));
    crate::trace!("wq: thread {port:#x} runs flags {:#x}", item.flags);
    super::cur(|t| {
        t.servicing = item.kqid;
        t.manager = item.flags & 0x0010_0000 != 0;
    });
    let r = wq_regs(stack_lo, port, &item);
    for i in 0..6 {
        frame.set_x(i, r.x[i]);
    }
    frame.set_sp(r.sp);
    frame.set_pc(r.pc);
    frame.set_x(30, 0);
    frame.set_x(29, 0);
    Ret::Frame
}

pub fn bsd(n: u64, a: &[u64; 8], frame: &mut Frame) -> Ret {
    match n {
        366 => {
            // bsdthread_register(threadstart, wqthread, pthsize, data, datasize, dispatchqueue_offset)
            THREAD_START.store(a[0], Ordering::Relaxed);
            WQ_START.store(a[1], Ordering::Relaxed);
            PTHREAD_SIZE.store(a[2], Ordering::Relaxed);
            if a[3] != 0 && a[4] >= 40 {
                let d = a[3];
                TSD_OFFSET.store(super::rd32(d + 24) as u64, Ordering::Relaxed);
                MACH_SELF_OFFSET.store(super::rd32(d + 32) as u64, Ordering::Relaxed);
                wr64(d + 16, 0); // main_qos: unspecified
                wr64(d + 36, 0); // stack_addr_hint
                if a[4] >= 48 {
                    wr32(d + 44, 0x100); // mutex_default_policy: use ulock
                }
            }
            crate::trace!(
                "bsdthread_register start={:#x} wq={:#x} pthsize={:#x} tsd_off={:#x} data={:02x?}",
                a[0],
                a[1],
                a[2],
                TSD_OFFSET.load(Ordering::Relaxed),
                super::rd_bytes(a[3], a[4] as usize)
            );
            Ret::Ok(0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x40 | 0x80 | 0x4000_0000)
        }
        360 => {
            // bsdthread_create(func, arg, stack, pthread, flags)
            let (func, arg, stack, pthread, flags) = (a[0], a[1], a[2], a[3], a[4] as u32);
            let port = mach::new_port(mach::Kind::Thread(0));
            let tsd = pthread + TSD_OFFSET.load(Ordering::Relaxed);
            wr64(tsd + MACH_SELF_OFFSET.load(Ordering::Relaxed), port as u64);
            let mut r = GuestRegs::default();
            r.x[0] = pthread;
            r.x[1] = port as u64;
            r.x[2] = func;
            r.x[3] = arg;
            r.x[4] = stack;
            r.x[5] = (flags | 0x1000_0000) as u64; // PTHREAD_START_TSD_BASE_SET
            r.sp = stack;
            r.pc = THREAD_START.load(Ordering::Relaxed);
            r.tpidr = tsd;
            spawn_guest(r, port, false, (0, stack), 0);
            Ret::Ok(pthread)
        }
        361 => {
            // bsdthread_terminate(freeaddr, freesize, kport, joinsem)
            let port = super::cur(|t| t.port);
            super::kq::thread_exit(port);
            super::signal::thread_exit(port);
            // the port no longer names a thread (task_threads leaves it out)
            set_thread_port_tid_to(port, 0);
            if a[3] != 0 {
                mach::sema_signal(a[3] as u32, false);
            }
            if a[1] != 0 {
                let _ = mem::unmap(a[0], a[1]);
            }
            unsafe { sys::raw(sys::nr::EXIT, [0, 0, 0, 0, 0, 0]) };
            unreachable!()
        }
        367 => Ret::Ok(0),
        368 => {
            // workq_kernreturn(options, item, affinity, prio)
            match a[0] {
                0x10 | 0x80 | 0x400 => Ret::Ok(0),
                0x200 => should_narrow(a[2]),
                0x20 | 0x30 => {
                    // WQOPS_QUEUE_REQTHREADS(2)(options, item, reqcount, priority)
                    let n = a[2] as u32 as u64;
                    if n == 0 || n > u16::MAX as u64 {
                        return Ret::Err(22);
                    }
                    wq_request(n, a[3], a[0] == 0x30);
                    Ret::Ok(0)
                }
                0x04 => wq_park(frame),
                0x40 => {
                    // WQOPS_THREAD_KEVENT_RETURN: apply the thread's changes, then park
                    super::kq::workq_changes(a[1], a[2] as usize);
                    wq_park(frame)
                }
                0x100 => {
                    // WQOPS_THREAD_WORKLOOP_RETURN: apply the servicer's
                    // changes; it runs again if the workloop gave it events
                    let id = super::cur(|t| std::mem::take(&mut t.servicing));
                    let events = super::kq::workloop_return(id, a[1], a[2] as usize);
                    if events.is_empty() {
                        wq_park(frame)
                    } else {
                        let pp = events
                            .iter()
                            .map(|e| e.qos as u32 as u64)
                            .max()
                            .unwrap_or(0);
                        let item = Item {
                            flags: wq_flags(pp) | 0x0008_0000 | 0x0040_0000,
                            events,
                            kqid: id,
                        };
                        wq_run(frame, item)
                    }
                }
                op => {
                    super::log(&format!("workq_kernreturn: unsupported op {op:#x}"));
                    Ret::Err(45)
                }
            }
        }
        301 => psynch_mutexwait(a[0]),
        302 => {
            psynch_wake(a[0], 1);
            Ret::Ok(0)
        }
        303 => {
            // cvbroad(cv, cvlsgen, cvudgen = U<<32 | diffgen, flags, mutex, mugen, tid)
            let n = ((a[2] & 0xffff_ffff) as u32 >> 8).max(1);
            psynch_wake(a[0], n);
            Ret::Ok(0)
        }
        304 => {
            psynch_wake(a[0], 1);
            Ret::Ok(0)
        }
        305 => psynch_cvwait(a),
        312 => {
            if let Some(m) = PSYNCH.lock().unwrap().as_mut() {
                m.remove(&a[0]);
            }
            Ret::Ok(0)
        }
        515 | 544 => ulock_wait(n, a),
        516 => ulock_wake(a),
        // bsdthread_ctl BSDTHREAD_CTL_QOS_MAX_PARALLELISM: the CPU count,
        // as XNU (and the real Simulator, which reports the host's CPUs).
        // It answered 1 while the workqueue brought up one thread per
        // request (dispatch_apply's helpers then piled up); now every
        // requested thread arrives, constrained ones are admitted up to the
        // CPU count, and idle ones retire.
        478 if a[0] == 0x800 => Ret::Ok(super::commpage::ncpus() as u64),
        478 => Ret::Ok(0), // other bsdthread_ctl: QoS overrides are advisory here
        _ => {
            super::unimplemented("bsd", n as i64, super::names::bsd(n), frame);
            Ret::Err(78)
        }
    }
}

/// psynch (pthread mutexes that are not ulock-based, and condition
/// variables): per-address wakeup tokens. libpthread re-checks its own
/// sequence words after every return, so a wakeup is a hint; tokens make a
/// wake that races ahead of its waiter (a prepost) not get lost.
static PSYNCH: Mutex<Option<std::collections::HashMap<u64, u32>>> = Mutex::new(None);
static PSYNCH_CV: Condvar = Condvar::new();
const PTHRW_INC: u64 = 0x100;

fn psynch_wake(addr: u64, n: u32) {
    let mut g = PSYNCH.lock().unwrap();
    *g.get_or_insert_with(Default::default)
        .entry(addr)
        .or_insert(0) += n;
    PSYNCH_CV.notify_all();
}

/// Wait for a token; `None` timeout waits forever. Returns false on timeout.
fn psynch_take(addr: u64, timeout_ns: Option<u64>) -> bool {
    let deadline =
        timeout_ns.map(|t| std::time::Instant::now() + std::time::Duration::from_nanos(t));
    let mut g = PSYNCH.lock().unwrap();
    loop {
        let m = g.get_or_insert_with(Default::default);
        if let Some(c) = m.get_mut(&addr) {
            if *c > 0 {
                *c -= 1;
                if *c == 0 {
                    m.remove(&addr);
                }
                return true;
            }
        }
        let wait = match deadline {
            Some(d) => {
                let now = std::time::Instant::now();
                if now >= d {
                    return false;
                }
                d - now
            }
            None => std::time::Duration::from_millis(100),
        };
        if super::signal::interrupted() {
            return false;
        }
        g = PSYNCH_CV.wait_timeout(g, wait).unwrap().0;
    }
}

fn psynch_mutexwait(addr: u64) -> Ret {
    // spurious returns are fine (the caller retries); bound the wait so a
    // wakeup the kernel would have given via its own queue cannot be missed
    psynch_take(addr, Some(20_000_000));
    Ret::Ok(0)
}

/// cvwait(cv, cvlsgen, cvugen, mutex, mugen, flags, sec, nsec)
fn psynch_cvwait(a: &[u64; 8]) -> Ret {
    let (cv, mutex, sec, nsec) = (a[0], a[3], a[6] as i64, a[7] as u32 & 0x3fff_ffff);
    if mutex != 0 {
        // _PTHREAD_MTX_OPT_NOTIFY: the kernel wakes the mutex's next waiter
        psynch_wake(mutex, 1);
    }
    let timeout = if sec == 0 && nsec == 0 {
        None
    } else {
        Some(sec.max(0) as u64 * 1_000_000_000 + nsec as u64)
    };
    if psynch_take(cv, timeout) {
        Ret::Ok(PTHRW_INC)
    } else if super::signal::interrupted() {
        Ret::Err(4) // EINTR: a spurious wakeup to libpthread
    } else {
        Ret::Err(60)
    }
}

const FUTEX_WAIT_PRIVATE: u64 = 128;
const FUTEX_WAKE_PRIVATE: u64 = 129;

/// Waiters per ulock address: adds `delta` and returns the new count.
fn ulock_waiters(addr: u64, delta: i32) -> u32 {
    use std::collections::HashMap;
    static WAITERS: Mutex<Option<HashMap<u64, u32>>> = Mutex::new(None);
    let mut g = WAITERS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    let c = m.entry(addr).or_insert(0);
    *c = (*c as i64 + delta as i64).max(0) as u32;
    let n = *c;
    if n == 0 {
        m.remove(&addr);
    }
    n
}

fn ulock_wait(n: u64, a: &[u64; 8]) -> Ret {
    // ulock_wait(op, addr, value, timeout_us) / ulock_wait2(op, addr, value, timeout_ns, value2)
    let (op, addr, value) = (a[0], a[1], a[2]);
    let no_errno = op & 0x0100_0000 != 0;
    let timeout_ns = if n == 544 { a[3] } else { a[3] * 1000 };
    let ts = [
        (timeout_ns / 1_000_000_000) as i64,
        (timeout_ns % 1_000_000_000) as i64,
    ];
    let tsp = if timeout_ns == 0 {
        0
    } else {
        ts.as_ptr() as u64
    };
    // XNU returns the number of other threads still waiting on the address
    // (os_unfair_lock keeps its waiters bit by it); libdispatch on iOS 26
    // treats anything but 0 as an error where only one thread can wait (a
    // thread's own event, while it dispatch_syncs onto the main queue)
    ulock_waiters(addr, 1);
    let r = sys::call(
        sys::nr::FUTEX,
        [addr, FUTEX_WAIT_PRIVATE, value & 0xffff_ffff, tsp, 0, 0],
    );
    let others = ulock_waiters(addr, -1);
    let res = match r {
        Ok(_) => Ok(others as u64),
        Err(11) => Ok(0),
        Err(110) => Err(60),
        Err(4) => Err(4),
        Err(e) => Err(super::bsd::errno(e)),
    };
    match res {
        Ok(v) => Ret::Ok(v),
        Err(e) if no_errno => Ret::Ok((-(e as i64)) as u64),
        Err(e) => Ret::Err(e),
    }
}

fn ulock_wake(a: &[u64; 8]) -> Ret {
    let (op, addr) = (a[0], a[1]);
    let all = op & 0x100 != 0;
    let no_errno = op & 0x0100_0000 != 0;
    let r = sys::call(
        sys::nr::FUTEX,
        [
            addr,
            FUTEX_WAKE_PRIVATE,
            if all { i32::MAX as u64 } else { 1 },
            0,
            0,
            0,
        ],
    );
    match r {
        Ok(0) if no_errno => Ret::Ok((-2i64) as u64),
        Ok(0) => Ret::Err(2),
        Ok(_) => Ret::Ok(0),
        Err(e) => Ret::Err(super::bsd::errno(e)),
    }
}

/// __semwait_signal(cond_sem, mutex_sem, timeout, relative, tv_sec, tv_nsec)
pub fn semwait_signal(a: &[u64; 8]) -> Ret {
    let (cond, mutex, timeout, relative, sec, nsec) =
        (a[0] as u32, a[1] as u32, a[2] != 0, a[3] != 0, a[4], a[5]);
    if mutex != 0 {
        mach::sema_signal(mutex, false);
    }
    let ns = if timeout {
        let t = sec * 1_000_000_000 + nsec;
        if relative {
            Some(t)
        } else {
            Some(t.saturating_sub(sys::now_ns(0)))
        }
    } else {
        None
    };
    if cond == 0 {
        let ns = ns.unwrap_or(0);
        let ts = [(ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64];
        unsafe { sys::raw(sys::nr::NANOSLEEP, [ts.as_ptr() as u64, 0, 0, 0, 0, 0]) };
        return Ret::Err(60);
    }
    match mach::sema_wait(cond, ns) {
        0 => Ret::Ok(0),
        49 => Ret::Err(60),
        _ => Ret::Err(22),
    }
}

#[allow(dead_code)]
pub fn stack_of_frame(frame: &Frame) -> u64 {
    rd64(frame.sp())
}
