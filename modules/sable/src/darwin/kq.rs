//! kqueue: kevent, kevent64, kevent_qos and the workqueue kqueue that
//! libdispatch's event manager and dispatch sources run on.
//!
//! Filters: EVFILT_USER, EVFILT_MACHPORT, EVFILT_TIMER, EVFILT_READ/WRITE,
//! EVFILT_SOCK (a socket's connection events, from poll and the TCP state).
//! Others (PROC, SIGNAL, VNODE, VM, EXCEPT, FS) register but never fire.
//! Knotes on the workqueue kqueue (KEVENT_FLAG_WORKQ) are delivered to
//! workqueue threads with WQ_FLAG_THREAD_KEVENT, exactly as XNU does, by a
//! host service thread that watches timers, fds and Mach port queues.
//!
//! Mach ports are reported as MACH_RCV_TOO_LARGE with the message size and
//! the port name (MACH_RCV_LARGE_IDENTITY), so libdispatch receives the
//! message itself with mach_msg.

use super::{Ret, mach, rd_bytes, sys, wr_bytes};
use std::collections::HashMap;
use std::sync::{Condvar, Mutex};

pub const EVFILT_READ: i16 = -1;
pub const EVFILT_WRITE: i16 = -2;
pub const EVFILT_TIMER: i16 = -7;
pub const EVFILT_MACHPORT: i16 = -8;
pub const EVFILT_USER: i16 = -10;
pub const EVFILT_SOCK: i16 = -13;

const EV_ADD: u16 = 0x1;
const EV_DELETE: u16 = 0x2;
const EV_ENABLE: u16 = 0x4;
const EV_DISABLE: u16 = 0x8;
const EV_ONESHOT: u16 = 0x10;
const EV_CLEAR: u16 = 0x20;
const EV_RECEIPT: u16 = 0x40;
const EV_DISPATCH: u16 = 0x80;
const EV_UDATA_SPECIFIC: u16 = 0x100;
const EV_ERROR: u16 = 0x4000;

const NOTE_TRIGGER: u32 = 0x0100_0000;
const MANAGER_FLAG: i32 = 0x0200_0000; // _PTHREAD_PRIORITY_EVENT_MANAGER_FLAG

pub const KEVENT_FLAG_IMMEDIATE: u64 = 0x1;
pub const KEVENT_FLAG_ERROR_EVENTS: u64 = 0x2;
pub const KEVENT_FLAG_WORKQ: u64 = 0x20;

pub const WORKQ_KQ: i64 = -1;

/// The kernel's view of one event (kevent_qos_s).
#[derive(Clone, Copy, Default, Debug)]
pub struct Kev {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub qos: i32,
    pub udata: u64,
    pub fflags: u32,
    pub xflags: u32,
    pub data: i64,
    pub ext: [u64; 4],
}

impl Kev {
    pub fn from_qos(b: &[u8]) -> Kev {
        let u64at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        Kev {
            ident: u64at(0),
            filter: i16::from_le_bytes(b[8..10].try_into().unwrap()),
            flags: u16::from_le_bytes(b[10..12].try_into().unwrap()),
            qos: i32::from_le_bytes(b[12..16].try_into().unwrap()),
            udata: u64at(16),
            fflags: u32::from_le_bytes(b[24..28].try_into().unwrap()),
            xflags: u32::from_le_bytes(b[28..32].try_into().unwrap()),
            data: u64at(32) as i64,
            ext: [u64at(40), u64at(48), u64at(56), u64at(64)],
        }
    }
    pub fn to_qos(&self) -> [u8; 72] {
        let mut b = [0u8; 72];
        b[0..8].copy_from_slice(&self.ident.to_le_bytes());
        b[8..10].copy_from_slice(&self.filter.to_le_bytes());
        b[10..12].copy_from_slice(&self.flags.to_le_bytes());
        b[12..16].copy_from_slice(&self.qos.to_le_bytes());
        b[16..24].copy_from_slice(&self.udata.to_le_bytes());
        b[24..28].copy_from_slice(&self.fflags.to_le_bytes());
        b[28..32].copy_from_slice(&self.xflags.to_le_bytes());
        b[32..40].copy_from_slice(&self.data.to_le_bytes());
        for i in 0..4 {
            b[40 + i * 8..48 + i * 8].copy_from_slice(&self.ext[i].to_le_bytes());
        }
        b
    }
    fn from64(b: &[u8]) -> Kev {
        let u64at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        Kev {
            ident: u64at(0),
            filter: i16::from_le_bytes(b[8..10].try_into().unwrap()),
            flags: u16::from_le_bytes(b[10..12].try_into().unwrap()),
            fflags: u32::from_le_bytes(b[12..16].try_into().unwrap()),
            data: u64at(16) as i64,
            udata: u64at(24),
            ext: [u64at(32), u64at(40), 0, 0],
            ..Default::default()
        }
    }
    fn to64(&self) -> [u8; 48] {
        let mut b = [0u8; 48];
        b[0..8].copy_from_slice(&self.ident.to_le_bytes());
        b[8..10].copy_from_slice(&self.filter.to_le_bytes());
        b[10..12].copy_from_slice(&self.flags.to_le_bytes());
        b[12..16].copy_from_slice(&self.fflags.to_le_bytes());
        b[16..24].copy_from_slice(&self.data.to_le_bytes());
        b[24..32].copy_from_slice(&self.udata.to_le_bytes());
        b[32..40].copy_from_slice(&self.ext[0].to_le_bytes());
        b[40..48].copy_from_slice(&self.ext[1].to_le_bytes());
        b
    }
    fn from32(b: &[u8]) -> Kev {
        let u64at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        Kev {
            ident: u64at(0),
            filter: i16::from_le_bytes(b[8..10].try_into().unwrap()),
            flags: u16::from_le_bytes(b[10..12].try_into().unwrap()),
            fflags: u32::from_le_bytes(b[12..16].try_into().unwrap()),
            data: u64at(16) as i64,
            udata: u64at(24),
            ..Default::default()
        }
    }
    fn to32(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[..32].copy_from_slice(&self.to64()[..32]);
        b
    }
}

#[derive(Clone, Debug)]
struct Knote {
    kev: Kev,
    /// the flags every delivery reports: as registered (XNU's kn_flags, kept
    /// across EV_ENABLE/EV_DISABLE touches), EV_CLEAR forced on timers
    kflags: u16,
    disabled: bool,
    fired: bool,
    deadline_ns: Option<u64>,
    period_ns: u64,
    /// thread port of the workqueue thread handling it (-1: handed out, 0: none)
    owner: i64,
    /// EVFILT_SOCK with EV_CLEAR: the NOTE_* states already reported
    sock_seen: u32,
}

#[derive(Default)]
struct Kq {
    notes: Vec<Knote>,
    wl: Workloop,
}

/// The kernel half of a libdispatch workloop, after XNU's kqworkloop
/// (bsd/kern/kern_event.c, read for its semantics):
///
/// - one thread-request knote (NOTE_WL_THREAD_REQUEST): attaching or
///   touching it activates it; it is EV_CLEAR, so delivering it to a
///   servicer consumes the activation;
/// - at most one servicer bound to the workloop; it gets the thread request
///   and the workloop's other ready knotes, and stays bound until it
///   returns (WQOPS_THREAD_WORKLOOP_RETURN), also while it blocks in a
///   sync wait;
/// - an owner: the thread that holds the drain lock of the workloop's queue
///   outside a servicer (a dispatch_sync owner). NOTE_WL_DISCOVER_OWNER names
///   it (the lock word libdispatch points at), NOTE_WL_END_OWNERSHIP from
///   the owner itself ends it. While there is an owner no servicer is
///   brought up: the owner drains, and libdispatch relies on that to take a
///   queue off its workloop (clear DISPATCH_QUEUE_ENQUEUED) and only then
///   delete the thread request. Delivering the request in that window is
///   libdispatch's "BUG IN LIBDISPATCH: Invalid wlh state";
/// - sync knotes (NOTE_WL_SYNC_WAIT / NOTE_WL_SYNC_WAKE), one per waiter
///   thread (ident = its thread port): a wait blocks until the knote has
///   been woken; a wake before the wait leaves the knote woken; the waiter
///   deletes its knote with SYNC_END; deleting a waited, unwoken knote
///   wakes the waiter.
#[derive(Default)]
struct Workloop {
    /// The create reference keeps an attributed workloop alive between events.
    explicitly_created: bool,
    outside_qos: bool,
    request: Option<Kev>,
    request_active: bool,
    bind: Bind,
    /// thread port name of the owner (0: none)
    owner: u32,
    sync: HashMap<u64, SyncKnote>,
    /// where libdispatch keeps the queue's state word (for SABLE_KSTATS)
    state_addr: u64,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Bind {
    #[default]
    None,
    /// handed to the workqueue; no thread has taken it yet
    Pending,
    /// bound to the workqueue thread with this thread port
    Bound(u32),
}

#[derive(Default, Clone, Copy, Debug)]
struct SyncKnote {
    woken: bool,
}

impl Workloop {
    /// Nothing left: the kernel would free the kqworkloop.
    fn idle(&self) -> bool {
        !self.explicitly_created
            && self.request.is_none()
            && self.bind == Bind::None
            && self.owner == 0
            && self.sync.is_empty()
    }
}

pub const EVFILT_WORKLOOP: i16 = -17;
const NOTE_WL_THREAD_REQUEST: u32 = 0x1;
const NOTE_WL_SYNC_WAIT: u32 = 0x4;
const NOTE_WL_SYNC_WAKE: u32 = 0x8;
const NOTE_WL_SYNC_IPC: u32 = 0x8000_0000;
const NOTE_WL_COMMANDS_MASK: u32 = 0x8000_000f;
const NOTE_WL_END_OWNERSHIP: u32 = 0x20;
const NOTE_WL_DISCOVER_OWNER: u32 = 0x80;
const NOTE_WL_IGNORE_ESTALE: u32 = 0x100;
const EV_EXTIDX_WL_ADDR: usize = 1;
const EV_EXTIDX_WL_MASK: usize = 2;
const EV_EXTIDX_WL_VALUE: usize = 3;
const ENOENT: i32 = 2;
const ESTALE: i32 = 70;

struct State {
    kqs: HashMap<i64, Kq>,
    /// Dynamic IDs have a separate namespace from file descriptors.
    workloops: HashMap<i64, Kq>,
    service: bool,
    /// XNU runs at most one event-manager thread at a time.
    manager_active: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static CV: Condvar = Condvar::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap();
    let s = g.get_or_insert_with(|| State {
        kqs: HashMap::new(),
        workloops: HashMap::new(),
        service: false,
        manager_active: false,
    });
    f(s)
}

/// For SABLE_KSTATS: kqueues, workloops and knotes, and workloops whose
/// queue is enqueued but that nothing will service (no thread request
/// pending, no servicer, no owner): work queued there is never run.
pub fn stats() -> String {
    with(|s| {
        let wl = s.workloops.len();
        let notes: usize = s
            .kqs
            .values()
            .chain(s.workloops.values())
            .map(|k| k.notes.len())
            .sum();
        let sync: usize = s.workloops.values().map(|k| k.wl.sync.len()).sum();
        let owned = s.workloops.values().filter(|k| k.wl.owner != 0).count();
        let mut stranded = Vec::new();
        for (id, k) in &s.workloops {
            let w = &k.wl;
            let pending = w.request.is_some() && w.request_active;
            if pending || w.bind != Bind::None || w.owner != 0 || w.state_addr == 0 {
                continue;
            }
            let readable = super::mem::SPACE
                .lock()
                .unwrap()
                .find(w.state_addr)
                .is_some_and(|(_, r)| r.prot & 1 != 0);
            if !readable {
                continue;
            }
            let v = read_guest_u64(w.state_addr);
            let suspended = v >> 55 != 0;
            let locked = v as u32 & !3 != 0;
            if v & 1 != 0 && !suspended && !locked {
                stranded.push(format!("{id:#x}={v:#x}"));
            }
        }
        let o = std::sync::atomic::Ordering::Relaxed;
        let loops = LOOPS.load(o).max(1);
        format!(
            "service loops {loops} timeouts {} pokes {} mean wait {} us | kqs {} workloops {wl} knotes {notes} sync {sync} owned {owned} stranded {} {}",
            TIMEOUTS.load(o),
            POKES.load(o),
            WAIT_NS.load(o) / loops / 1000,
            s.kqs.len() + wl,
            stranded.len(),
            stranded.join(",")
        )
    })
}

/// Something changed (a message was queued, a knote was added): re-check.
pub fn poke() {
    POKES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    DIRTY.store(true, std::sync::atomic::Ordering::Release);
    CV.notify_all();
    if POLLING.load(std::sync::atomic::Ordering::Acquire) {
        let fd = POKE_FD.load(std::sync::atomic::Ordering::Relaxed);
        if fd >= 0 {
            let one = 1u64;
            let _ = sys::call(
                sys::nr::WRITE,
                [fd as u64, &one as *const u64 as u64, 8, 0, 0, 0],
            );
        }
    }
}

/// Ports (or port sets) an EVFILT_MACHPORT knote watches, with how many.
/// A message to any other port does not wake the service thread: animating
/// phones sent several per frame, and each woke it (279 wakeups/s a phone).
static WATCHED: Mutex<Option<HashMap<u32, u32>>> = Mutex::new(None);

fn watch_new(c: &Kev) {
    if c.filter == EVFILT_MACHPORT {
        let mut g = WATCHED.lock().unwrap();
        *g.get_or_insert_with(HashMap::new)
            .entry(c.ident as u32)
            .or_insert(0) += 1;
    }
}

fn watch(n: &Knote, add: bool) {
    if n.kev.filter != EVFILT_MACHPORT {
        return;
    }
    let mut g = WATCHED.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    let port = n.kev.ident as u32;
    if add {
        *m.entry(port).or_insert(0) += 1;
    } else if let Some(c) = m.get_mut(&port) {
        *c -= 1;
        if *c == 0 {
            m.remove(&port);
        }
    }
}

/// A message was queued on `port` (a member of `sets`): wake the service
/// thread only if a knote watches it.
pub fn message_for(port: u32, sets: &[u32]) {
    let watched = WATCHED
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|m| m.contains_key(&port) || sets.iter().any(|s| m.contains_key(s)));
    if watched {
        poke();
    }
}

/// The service thread waits in ppoll on knote descriptors (not every 5 ms
/// in a loop) while this is set; pokes then also write POKE_FD (an eventfd).
/// For SABLE_KSTATS: service loop iterations, waits that timed out, pokes.
pub static LOOPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static TIMEOUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static POKES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static WAIT_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Set by every poke; the service loop checks it right before it sleeps, so
/// a poke between its scan and its wait is not lost.
static DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// While the service thread sleeps: the monotonic time (ns) it wakes by (0: awake).
static SLEEP_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static POLLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static POKE_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
/// A timerfd the service thread also sleeps on (-1 if the sandbox refuses
/// timerfd): arming an earlier mk_timer moves it forward with
/// timerfd_settime, so the kernel wakes the service thread at the deadline
/// and the arm does not have to (a display link re-arms every frame).
static TIMER_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Have TIMER_FD fire `due` from now (if it would fire later).
fn timerfd_arm(due: std::time::Duration) -> bool {
    let fd = TIMER_FD.load(std::sync::atomic::Ordering::Relaxed);
    if fd < 0 {
        return false;
    }
    let due = due.max(std::time::Duration::from_nanos(1));
    // itimerspec { interval {0, 0}, value {sec, nsec} }, relative
    let spec = [0i64, 0, due.as_secs() as i64, due.subsec_nanos() as i64];
    sys::call(
        sys::nr::TIMERFD_SETTIME,
        [fd as u64, 0, spec.as_ptr() as u64, 0, 0, 0],
    )
    .is_ok()
}

/// Wait until a descriptor is ready, a poke arrives or `wait` passes.
/// `fds`: (descriptor, poll events) the service thread waits on.
fn poll_wait(fds: &[(i32, i32)], wait: std::time::Duration) {
    let poke = POKE_FD.load(std::sync::atomic::Ordering::Relaxed);
    let tfd = TIMER_FD.load(std::sync::atomic::Ordering::Relaxed);
    let mut p: Vec<[i32; 2]> = Vec::with_capacity(fds.len() + 2);
    p.push([poke, 1]); // POLLIN
    if tfd >= 0 {
        p.push([tfd, 1]);
    }
    for (fd, events) in fds {
        p.push([*fd, *events]);
    }
    let ts = [wait.as_secs() as i64, wait.subsec_nanos() as i64];
    unsafe {
        sys::raw(
            sys::nr::PPOLL,
            [
                p.as_mut_ptr() as u64,
                p.len() as u64,
                ts.as_ptr() as u64,
                0,
                8,
                0,
            ],
        )
    };
    // clear the eventfd and the timerfd (non-blocking)
    let mut v = 0u64;
    let _ = sys::call(
        sys::nr::READ,
        [poke as u64, &mut v as *mut u64 as u64, 8, 0, 0, 0],
    );
    if tfd >= 0 {
        let _ = sys::call(
            sys::nr::READ,
            [tfd as u64, &mut v as *mut u64 as u64, 8, 0, 0, 0],
        );
    }
}

fn now_mono() -> u64 {
    sys::now_ns(1)
}

fn timer_deadline(k: &Kev) -> (u64, u64) {
    let (ff, data) = (k.fflags, k.data.max(0) as u64);
    let mult = if ff & 0x100 != 0 {
        0 // NOTE_MACHTIME
    } else if ff & 4 != 0 {
        1
    } else if ff & 2 != 0 {
        1000
    } else if ff & 1 != 0 {
        1_000_000_000
    } else {
        1_000_000
    };
    let span = if mult == 0 {
        mach::abs_to_ns(data)
    } else {
        data * mult
    };
    if ff & 8 != 0 {
        // NOTE_ABSOLUTE: machtime is on the mach_absolute_time clock, else wall clock
        let now_abs = if ff & 0x100 != 0 {
            mach::abs_to_ns(super::commpage::abs_time())
        } else {
            sys::now_ns(0)
        };
        let left = span.saturating_sub(now_abs);
        (now_mono() + left, 0)
    } else {
        (
            now_mono() + span,
            if k.flags & EV_ONESHOT == 0 {
                span.max(1)
            } else {
                0
            },
        )
    }
}

fn matches(n: &Knote, c: &Kev) -> bool {
    n.kev.ident == c.ident
        && n.kev.filter == c.filter
        && (n.kev.flags & EV_UDATA_SPECIFIC == 0 || n.kev.udata == c.udata)
}

/// What one EVFILT_WORKLOOP change did.
#[derive(Default, Debug, PartialEq)]
struct WlResult {
    /// error for an EV_ERROR event (0: none)
    err: i32,
    /// the calling thread must block until the sync knote with this ident is woken
    wait: Option<u64>,
    /// the state word as read for the debounce (XNU copies it back to ext[VALUE])
    seen: Option<u64>,
}

/// Apply one EVFILT_WORKLOOP change for the thread with port `me`.
/// `read` loads the 64-bit word at the debounce address.
fn apply_workloop(wl: &mut Workloop, c: &Kev, me: u32, read: impl Fn(u64) -> u64) -> WlResult {
    let mut r = WlResult::default();
    if c.fflags & NOTE_WL_SYNC_IPC != 0 {
        return r;
    }
    let cmd = c.fflags & NOTE_WL_COMMANDS_MASK;
    let del = c.flags & EV_DELETE != 0;
    // A delete without EV_ADD of a knote that does not exist fails before
    // the filter runs (libdispatch's SYNC_END redrives on that ENOENT when
    // a waiter has not registered yet).
    if del && c.flags & EV_ADD == 0 {
        let exists = match cmd {
            NOTE_WL_THREAD_REQUEST => wl.request.is_some(),
            _ => wl.sync.contains_key(&c.ident),
        };
        if !exists {
            r.err = ENOENT;
            return r;
        }
    }
    // Phase 1 (filt_wlupdate): debounce against the queue's state word, read
    // under the workloop lock; discover the owner from its lock bits; the
    // owner ending its own ownership.
    let mut owner = wl.owner;
    let addr = c.ext[EV_EXTIDX_WL_ADDR];
    if addr != 0 {
        let now = read(addr);
        r.seen = Some(now);
        let mask = c.ext[EV_EXTIDX_WL_MASK];
        if now & mask != c.ext[EV_EXTIDX_WL_VALUE] & mask {
            r.err = ESTALE;
        } else if c.fflags & NOTE_WL_DISCOVER_OWNER != 0 {
            // libdispatch borrows the low two bits of the thread port name
            // for flags; Sable's names (like XNU's) always have them set
            let name = now as u32 & !3;
            if name != 0 {
                owner = name | 3;
            }
        }
    }
    if c.fflags & NOTE_WL_END_OWNERSHIP != 0 && owner == me {
        owner = 0;
    }
    // ownership changes even when the change itself is stale
    if owner != wl.owner {
        // a servicer is never also tracked as the owner
        wl.owner = if wl.bind == Bind::Bound(owner) {
            0
        } else {
            owner
        };
    }
    if r.err != 0 {
        crate::trace!(
            "kq: stale workloop change {:#x} on {:#x}: state {:#x}, expected {:#x} under {:#x}",
            c.fflags,
            c.ident,
            r.seen.unwrap_or(0),
            c.ext[EV_EXTIDX_WL_VALUE],
            c.ext[EV_EXTIDX_WL_MASK]
        );
        // A stale attach attaches nothing, a stale touch does not activate,
        // a stale delete drops nothing.
        if c.fflags & NOTE_WL_IGNORE_ESTALE != 0 {
            r.err = 0;
        }
        return r;
    }
    // Phase 2: the command.
    match cmd {
        NOTE_WL_THREAD_REQUEST => {
            if addr != 0 {
                wl.state_addr = addr;
            }
            if del {
                wl.request = None;
                wl.request_active = false;
            } else {
                wl.request = Some(*c);
                wl.request_active = true;
            }
        }
        NOTE_WL_SYNC_WAIT | NOTE_WL_SYNC_WAKE => {
            if del {
                // SYNC_END, or a waiter giving up: an unwoken waiter still
                // blocked on this knote is woken by its removal
                wl.sync.remove(&c.ident);
            } else if cmd == NOTE_WL_SYNC_WAKE {
                wl.sync.entry(c.ident).or_default().woken = true;
            } else if !wl.sync.entry(c.ident).or_default().woken {
                r.wait = Some(c.ident);
            }
        }
        _ => {}
    }
    r
}

/// The calling guest thread's port name (libdispatch's dispatch_tid).
fn my_port() -> u32 {
    super::cur(|t| t.port)
}

fn read_guest_u64(addr: u64) -> u64 {
    unsafe { std::ptr::read_volatile(addr as *const u64) }
}

/// Whether the workloop wants a servicer now: something to deliver, no
/// servicer bound or on its way, and no sync owner (XNU requests no thread
/// while there is one: kqworkloop_update_threads_qos).
fn wants_servicer(kq: &Kq) -> bool {
    if kq.wl.bind != Bind::None || kq.wl.owner != 0 {
        return false;
    }
    if kq.wl.request.is_some() && kq.wl.request_active {
        return true;
    }
    let now = now_mono();
    kq.notes.iter().any(|n| ready(n, now).is_some())
}

/// The servicer's own processing of the workloop (kqworkloop_begin_processing
/// and filt_wlprocess), done by the workqueue thread that took the item, just
/// before it enters the guest: the thread request (consumed: EV_CLEAR) and
/// the other ready knotes. Nothing, and no binding, if a sync owner appeared
/// or the request went away since the item was queued. Deciding this on the
/// service thread instead left milliseconds under load in which a sync owner
/// could take the queue off its workloop before the servicer ran.
fn take_delivery(kq: &mut Kq, port: u32, max: usize) -> Vec<Kev> {
    kq.wl.bind = Bind::None;
    if kq.wl.owner != 0 {
        return vec![];
    }
    let mut evs: Vec<Kev> = Vec::new();
    if let (Some(r), true) = (kq.wl.request, kq.wl.request_active) {
        let mut e = r;
        e.flags &= !(EV_ADD | EV_ENABLE | EV_DELETE | EV_DISABLE | EV_RECEIPT);
        evs.push(e);
        kq.wl.request_active = false;
    }
    evs.extend(collect(kq, max - evs.len(), 0, |_| true));
    if !evs.is_empty() {
        kq.wl.bind = Bind::Bound(port);
    }
    evs
}

/// Apply one change; returns an error code for EV_ERROR receipts.
fn apply(kq: &mut Kq, c: &Kev) -> i32 {
    if c.filter == EVFILT_WORKLOOP {
        return apply_workloop(&mut kq.wl, c, my_port(), read_guest_u64).err;
    }
    let idx = kq.notes.iter().position(|n| matches(n, c));
    if c.flags & EV_DELETE != 0 {
        return match idx {
            Some(i) => {
                watch(&kq.notes.remove(i), false);
                0
            }
            None => 2,
        };
    }
    let i = match idx {
        Some(i) => i,
        None if c.flags & EV_ADD != 0 => {
            watch_new(c);
            kq.notes.push(Knote {
                kev: *c,
                kflags: (c.flags & !0x200)
                    | if c.filter == EVFILT_TIMER {
                        EV_CLEAR
                    } else {
                        0
                    },
                disabled: false,
                fired: false,
                deadline_ns: None,
                period_ns: 0,
                owner: 0,
                sock_seen: 0,
            });
            kq.notes.len() - 1
        }
        None => return 2,
    };
    let n = &mut kq.notes[i];
    if c.flags & EV_ADD != 0 {
        let keep = n.kev.flags & (EV_DISPATCH | EV_CLEAR | EV_ONESHOT | EV_UDATA_SPECIFIC);
        n.kev = Kev {
            flags: c.flags | keep,
            ..*c
        };
    } else {
        n.kev.udata = c.udata;
    }
    if c.flags & EV_DISABLE != 0 {
        n.disabled = true;
    }
    if c.flags & (EV_ENABLE | EV_ADD) != 0 && c.flags & EV_DISABLE == 0 {
        n.disabled = false;
    }
    match c.filter {
        EVFILT_USER => {
            if c.fflags & NOTE_TRIGGER != 0 {
                n.fired = true;
            }
            // NOTE_FFCTRLMASK operations on the user flags
            let ctrl = c.fflags & 0xc000_0000;
            let ff = c.fflags & 0x00ff_ffff;
            n.kev.fflags = match ctrl {
                0x4000_0000 => (n.kev.fflags & 0x00ff_ffff) & ff, // AND
                0x8000_0000 => (n.kev.fflags & 0x00ff_ffff) | ff, // OR
                0xc000_0000 => ff,                                // COPY
                _ => n.kev.fflags & 0x00ff_ffff,
            };
        }
        EVFILT_TIMER if c.flags & EV_ADD != 0 || idx.is_none() => {
            let (d, p) = timer_deadline(c);
            n.deadline_ns = Some(d);
            n.period_ns = p;
            n.fired = false;
        }
        _ => {}
    }
    0
}

const EV_EOF: u16 = 0x8000;

/// Readiness of a descriptor: (data, end of file).
fn fd_ready(fd: u64, write: bool) -> Option<(i64, bool)> {
    let mut p = [fd as i32, if write { 4 } else { 1 }, 0i32];
    let ts = [0i64, 0];
    let r = unsafe {
        sys::raw(
            sys::nr::PPOLL,
            [p.as_mut_ptr() as u64, 1, ts.as_ptr() as u64, 0, 8, 0],
        )
    };
    if r <= 0 {
        return None;
    }
    let revents = (p[1] >> 16) as i16;
    if revents == 0 {
        return None;
    }
    // POLLHUP: the other end is gone (EV_EOF); POLLERR on a writer too
    let hup = revents & 0x10 != 0;
    if write {
        return Some((if hup { 0 } else { 65536 }, hup || revents & 8 != 0));
    }
    let mut n = 0i32;
    let _ = sys::call(
        sys::nr::IOCTL,
        [fd, 0x541B, &mut n as *mut i32 as u64, 0, 0, 0],
    );
    Some((n.max(if hup { 0 } else { 1 }) as i64, hup))
}

/// If the knote is ready, the event to report.
/// How many periods of a timer due at `d` have passed by `now` (1 for a
/// one-shot).
fn timer_count(n: &Knote, d: u64, now: u64) -> u64 {
    1 + (now - d).checked_div(n.period_ns).unwrap_or(0)
}

fn ready(n: &Knote, now: u64) -> Option<Kev> {
    if n.disabled || n.owner != 0 {
        return None;
    }
    let mut ev = n.kev;
    // XNU reports the knote's registered flags and the filter's own fflags
    // (not the requested ones); EV_VANISHED on input only asks to be told
    ev.flags = n.kflags;
    match n.kev.filter {
        EVFILT_USER => n.fired.then_some(ev),
        EVFILT_TIMER => match n.deadline_ns {
            Some(d) if now >= d => {
                // expirations since the last delivery
                ev.data = timer_count(n, d, now) as i64;
                ev.fflags = 0;
                Some(ev)
            }
            _ => None,
        },
        EVFILT_MACHPORT => {
            let (port, size) = mach::queued(n.kev.ident as u32)?;
            if n.kev.fflags & 2 != 0 {
                // MACH_RCV_MSG requested: report "too large" with identity and size
                ev.fflags = mach::MACH_RCV_TOO_LARGE;
                ev.data = port as i64;
                ev.ext[0] = 0;
                ev.ext[1] = size as u64;
            } else {
                ev.fflags = 0;
                ev.data = port as i64;
            }
            Some(ev)
        }
        EVFILT_READ | EVFILT_WRITE => {
            let (d, eof) = fd_ready(n.kev.ident, n.kev.filter == EVFILT_WRITE)?;
            ev.data = d;
            ev.fflags = 0;
            if eof {
                ev.flags |= EV_EOF;
            }
            Some(ev)
        }
        EVFILT_SOCK => {
            let mut now = super::socket::sock_events(n.kev.ident) & n.kev.fflags;
            if n.kev.flags & EV_CLEAR != 0 {
                now &= !n.sock_seen;
            }
            if now == 0 {
                return None;
            }
            ev.fflags = now;
            ev.data = 0;
            Some(ev)
        }
        _ => None,
    }
}

/// After reporting an event: one-shot, dispatch and clear semantics.
fn consumed(kq: &mut Kq, i: usize, owner: i64) -> bool {
    let n = &mut kq.notes[i];
    let f = n.kev.flags;
    if f & EV_ONESHOT != 0 {
        watch(&kq.notes.remove(i), false);
        return true;
    }
    if f & EV_DISPATCH != 0 {
        n.disabled = true;
    }
    if f & EV_CLEAR != 0 && n.kev.filter == EVFILT_USER {
        n.fired = false;
    }
    if n.kev.filter == EVFILT_SOCK {
        n.sock_seen = super::socket::sock_events(n.kev.ident);
    }
    if n.kev.filter == EVFILT_TIMER {
        // the next expiration on the timer's own schedule (the count of
        // missed ones went out with this delivery)
        n.deadline_ns = match n.deadline_ns {
            Some(d) if n.period_ns > 0 => {
                let now = now_mono().max(d);
                Some(d + timer_count(n, d, now) * n.period_ns)
            }
            _ => None,
        };
    }
    if owner != 0 && f & (EV_DISPATCH | EV_CLEAR) == 0 && n.kev.filter == EVFILT_MACHPORT {
        // level-triggered: hold it until the handling thread returns
        n.owner = owner;
    }
    false
}

fn collect(kq: &mut Kq, max: usize, owner: i64, filter: impl Fn(&Knote) -> bool) -> Vec<Kev> {
    let now = now_mono();
    let mut out = Vec::new();
    let mut i = 0;
    while i < kq.notes.len() && out.len() < max {
        if filter(&kq.notes[i]) {
            if let Some(ev) = ready(&kq.notes[i], now) {
                out.push(ev);
                if consumed(kq, i, owner) {
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// The next timer deadline and the descriptors to watch.
fn next_deadline(kq: &Kq) -> (Option<u64>, Vec<(i32, i32)>) {
    let mut d: Option<u64> = None;
    let mut fds = Vec::new();
    for n in &kq.notes {
        if n.disabled || n.owner != 0 {
            continue;
        }
        if let Some(t) = n.deadline_ns {
            d = Some(d.map_or(t, |x: u64| x.min(t)));
        }
        if matches!(n.kev.filter, EVFILT_READ | EVFILT_WRITE) {
            // POLLOUT / POLLIN
            fds.push((
                n.kev.ident as i32,
                if n.kev.filter == EVFILT_WRITE { 4 } else { 1 },
            ));
        }
        if n.kev.filter == EVFILT_SOCK {
            // a connect completes as writable (POLLOUT, only while it has
            // not); closes as POLLRDHUP, resets as POLLERR/POLLHUP (always
            // reported). Not POLLIN: unread data would wake it for nothing.
            let fd = n.kev.ident;
            let connected = super::socket::sock_events(fd) & 0x800 != 0;
            fds.push((fd as i32, if connected { 0x2000 } else { 0x2000 | 4 }));
        }
    }
    (d, fds)
}

/// The service thread: deliver ready workqueue-kqueue events to workqueue threads.
fn service() {
    // the eventfd pokes write while the service thread sleeps in ppoll
    if let Ok(fd) = sys::call(sys::nr::EVENTFD2, [0, 0x80800, 0, 0, 0, 0]) {
        // EFD_CLOEXEC | EFD_NONBLOCK
        POKE_FD.store(fd as i32, std::sync::atomic::Ordering::Relaxed);
    }
    // CLOCK_MONOTONIC, TFD_CLOEXEC | TFD_NONBLOCK
    if let Ok(fd) = sys::call(sys::nr::TIMERFD_CREATE, [1, 0x80800, 0, 0, 0, 0]) {
        TIMER_FD.store(fd as i32, std::sync::atomic::Ordering::Relaxed);
    }
    let mut g = STATE.lock().unwrap();
    loop {
        let s = g.as_mut().unwrap();
        let mut wait = std::time::Duration::from_millis(500);
        let mut poll_fds: Vec<(i32, i32)> = Vec::new();
        if POKE_FD.load(std::sync::atomic::Ordering::Relaxed) >= 0 {
            // from here pokes also count in the eventfd (it was in use last time)
            POLLING.store(true, std::sync::atomic::Ordering::Release);
        }
        if let Some(d) = super::mach::fire_timers() {
            wait = wait.min(d);
        }
        if let Some(d) = super::signal::tick() {
            wait = wait.min(d);
        }
        if super::thread::wq_tick() {
            wait = wait.min(std::time::Duration::from_millis(20));
        }
        let manager_busy = s.manager_active;
        if let Some(kq) = s.kqs.get_mut(&WORKQ_KQ) {
            // the event manager gets EVFILT_USER manager knotes; everything else goes to kevent threads
            let mgr = if manager_busy {
                vec![]
            } else {
                collect(kq, 16, 0, |n| n.kev.qos & MANAGER_FLAG != 0)
            };
            let rest = collect(kq, 16, -1, |n| n.kev.qos & MANAGER_FLAG == 0);
            if !mgr.is_empty() || !rest.is_empty() {
                if !mgr.is_empty() {
                    s.manager_active = true;
                }
                drop(g);
                crate::trace!("kq: deliver manager={mgr:?} kevent={rest:?}");
                if !mgr.is_empty() {
                    super::thread::wq_deliver(mgr, true);
                }
                if !rest.is_empty() {
                    super::thread::wq_deliver(rest, false);
                }
                g = STATE.lock().unwrap();
                continue;
            }
            let (d, fds) = next_deadline(kq);
            if let Some(d) = d {
                wait = wait.min(std::time::Duration::from_nanos(
                    d.saturating_sub(now_mono()),
                ));
            }
            poll_fds.extend(fds);
        }
        // workloops: one servicer at a time, carrying the thread request and ready knotes
        let s = g.as_mut().unwrap();
        let mut deliveries = Vec::new();
        for (id, kq) in &mut s.workloops {
            if kq.wl.bind != Bind::None || kq.wl.owner != 0 {
                continue;
            }
            if wants_servicer(kq) {
                kq.wl.bind = Bind::Pending;
                deliveries.push(*id);
            } else {
                let (d, fds) = next_deadline(kq);
                if let Some(d) = d {
                    wait = wait.min(std::time::Duration::from_nanos(
                        d.saturating_sub(now_mono()),
                    ));
                }
                poll_fds.extend(fds);
            }
        }
        if !deliveries.is_empty() {
            drop(g);
            for id in deliveries {
                crate::trace!("kq: request a servicer for workloop {id:#x}");
                super::thread::wq_request_workloop(id);
            }
            g = STATE.lock().unwrap();
            continue;
        }
        if DIRTY.swap(false, std::sync::atomic::Ordering::AcqRel) {
            continue; // something changed while scanning: scan again
        }
        LOOPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        WAIT_NS.fetch_add(wait.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        SLEEP_UNTIL.store(
            now_mono() + wait.as_nanos() as u64,
            std::sync::atomic::Ordering::Release,
        );
        if poll_fds.is_empty() && TIMER_FD.load(std::sync::atomic::Ordering::Relaxed) < 0 {
            POLLING.store(false, std::sync::atomic::Ordering::Release);
            let (g2, to) = CV.wait_timeout(g, wait).unwrap();
            g = g2;
            if to.timed_out() {
                TIMEOUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        } else {
            // descriptors to watch: sleep in ppoll on them and the poke
            // eventfd (pokes made since the loop's top are already counted)
            drop(g);
            poll_wait(&poll_fds, wait);
            g = STATE.lock().unwrap();
        }
        SLEEP_UNTIL.store(0, std::sync::atomic::Ordering::Release);
    }
}

/// XNU's KEVENT_PANIC_ON_NON_ENQUEUED_PROCESS check, as a log line: a thread
/// request handed to a servicer must find its queue enqueued
/// (DISPATCH_QUEUE_ENQUEUED, bit 0 of dq_state), or libdispatch stops with
/// "Invalid wlh state".
fn check_enqueued(id: i64, evs: &[Kev]) {
    for e in evs {
        if e.filter != EVFILT_WORKLOOP || e.fflags & NOTE_WL_THREAD_REQUEST == 0 {
            continue;
        }
        let addr = e.ext[EV_EXTIDX_WL_ADDR];
        if addr == 0 {
            continue;
        }
        let v = read_guest_u64(addr);
        let tag = v >> 48;
        if v != 0 && v & 1 == 0 && tag != 0 && tag != 0xdead && tag != 0xffff {
            super::log(&format!(
                "kq: workloop {id:#x} gets a thread request but its queue is not enqueued \
                 (dq_state {v:#x}, at request {:#x})",
                e.ext[EV_EXTIDX_WL_VALUE]
            ));
        }
    }
}

#[derive(Default)]
pub struct WorkloopDelivery {
    pub events: Vec<Kev>,
    pub outside_qos: bool,
}

/// A workqueue thread (port `port`) took the servicer item for workloop
/// `id`: bind it and hand it the events, or nothing (it then waits for other
/// work, as XNU unbinds a servicer that finds nothing to process).
pub fn workloop_process(id: i64, port: u32) -> WorkloopDelivery {
    let delivery = with(|s| {
        let Some(kq) = s.workloops.get_mut(&id) else {
            return WorkloopDelivery::default();
        };
        if kq.wl.bind != Bind::Pending {
            return WorkloopDelivery::default();
        }
        let events = take_delivery(kq, port, 16);
        let outside_qos = kq.wl.outside_qos;
        if events.is_empty() && kq.notes.is_empty() && kq.wl.idle() {
            s.workloops.remove(&id);
        }
        WorkloopDelivery {
            events,
            outside_qos,
        }
    });
    if delivery.events.is_empty() {
        poke();
    } else {
        crate::trace!(
            "kq: servicer {port:#x} takes events from workloop {id:#x}: {:?}",
            delivery.events
        );
        check_enqueued(id, &delivery.events);
    }
    delivery
}

/// The servicer returned (WQOPS_THREAD_WORKLOOP_RETURN) with its deferred
/// changes. As XNU's parking kevent (kqworkloop_end_processing): changes
/// that failed come back to this servicer as EV_ERROR events (libdispatch
/// redrives a stale ASYNC_LEAVE from the state it was refused for), and with
/// them whatever the workloop has ready if it has no owner. The servicer
/// stays bound and runs again with those events; it is unbound only when
/// there is nothing. Unbinding it while libdispatch still accounts the
/// thread request to it let a second servicer take the same request.
pub fn workloop_return(id: i64, list: u64, n: usize) -> WorkloopDelivery {
    crate::trace!("kq: servicer returned from workloop {id:#x} with {n} changes");
    let changes: Vec<Kev> = if list == 0 {
        vec![]
    } else {
        (0..n)
            .map(|i| Kev::from_qos(rd_bytes(list + i as u64 * 72, 72)))
            .collect()
    };
    let me = my_port();
    let delivery = with(|s| {
        let Some(kq) = s.workloops.get_mut(&id) else {
            return WorkloopDelivery::default();
        };
        let outside_qos = kq.wl.outside_qos;
        let mut evs = Vec::new();
        for c in &changes {
            let (err, seen) = if c.filter == EVFILT_WORKLOOP {
                let r = apply_workloop(&mut kq.wl, c, me, read_guest_u64);
                (r.err, r.seen)
            } else {
                (apply(kq, c), None)
            };
            if err != 0 {
                let mut e = Kev {
                    flags: c.flags | EV_ERROR,
                    data: err as i64,
                    ..*c
                };
                if let Some(v) = seen {
                    e.ext[EV_EXTIDX_WL_VALUE] = v;
                }
                evs.push(e);
            }
        }
        if kq.wl.bind != Bind::Bound(me) {
            return WorkloopDelivery {
                events: evs,
                outside_qos,
            };
        }
        let more = take_delivery(kq, me, 16usize.saturating_sub(evs.len()).max(1));
        evs.extend(more);
        if evs.is_empty() {
            kq.wl.bind = Bind::None;
            if kq.notes.is_empty() && kq.wl.idle() {
                s.workloops.remove(&id);
            }
        } else {
            kq.wl.bind = Bind::Bound(me);
        }
        WorkloopDelivery {
            events: evs,
            outside_qos,
        }
    });
    if delivery.events.is_empty() {
        poke();
    } else {
        crate::trace!(
            "kq: servicer {me:#x} stays on workloop {id:#x} with events: {:?}",
            delivery.events
        );
        check_enqueued(id, &delivery.events);
    }
    delivery
}

/// A guest thread exits: it can no longer own a workloop.
pub fn thread_exit(port: u32) {
    if port == 0 {
        return;
    }
    let mut any = false;
    with(|s| {
        s.workloops.retain(|_, kq| {
            if kq.wl.owner != port {
                return true;
            }
            kq.wl.owner = 0;
            any = true;
            !kq.notes.is_empty() || !kq.wl.idle()
        });
    });
    if any {
        poke();
    }
}

/// kqueue_workloop_ctl creates an attributed workloop before its first
/// knote. Destroy drops that reference; attached knotes and an active
/// servicer can keep the ID and its scheduling attributes alive.
pub fn workloop_ctl(a: &[u64; 8]) -> Ret {
    let size = a[3];
    if size < 4 {
        return Ret::Err(22);
    }
    let mut params = [0u8; 36];
    let len = size.min(params.len() as u64) as usize;
    if !super::mem::safe_read(a[2], &mut params[..len]) {
        return Ret::Err(14);
    }
    let word = |off: usize| u32::from_le_bytes(params[off..off + 4].try_into().unwrap());
    let id = i64::from_le_bytes(params[8..16].try_into().unwrap());
    if word(0) as u64 != size || id == 0 || id == -1 {
        return Ret::Err(22);
    }
    let flags = word(4);
    crate::trace!(
        "workloop_ctl cmd={} id={id:#x} flags={flags:#x} pri={} policy={}",
        a[0],
        word(16),
        word(20)
    );
    with(|s| match a[0] {
        1 => {
            const SCHED_PRI: u32 = 1;
            const SCHED_POL: u32 = 2;
            if flags == 0
                || (flags & SCHED_PRI != 0 && !(1..=63).contains(&word(16)))
                || (flags & SCHED_POL != 0 && !matches!(word(20), 1 | 2 | 4))
            {
                return Ret::Err(22);
            }
            // CPU budgets, work intervals and permanently bound threads
            // need kernel support beyond a normal workloop servicer.
            if flags & !(SCHED_PRI | SCHED_POL) != 0 {
                return Ret::Err(45);
            }
            let std::collections::hash_map::Entry::Vacant(entry) = s.workloops.entry(id) else {
                return Ret::Err(17);
            };
            let kq = entry.insert(Kq::default());
            kq.wl.explicitly_created = true;
            kq.wl.outside_qos = flags & SCHED_PRI != 0;
            Ret::Ok(0)
        }
        2 => {
            let Some(kq) = s.workloops.get_mut(&id) else {
                return Ret::Err(ENOENT);
            };
            if !std::mem::take(&mut kq.wl.explicitly_created) {
                return Ret::Err(22);
            }
            if kq.notes.is_empty() && kq.wl.idle() {
                s.workloops.remove(&id);
            }
            Ret::Ok(0)
        }
        _ => Ret::Err(22),
    })
}

/// kevent_id(id, changes, nchanges, events, nevents, data_out, data_avail, flags)
pub fn kevent_id(a: &[u64; 8]) -> Ret {
    let (id, changes, nchanges, events, nevents) =
        (a[0] as i64, a[1], a[2] as usize, a[3], a[4] as usize);
    let ch: Vec<Kev> = (0..nchanges)
        .map(|i| Kev::from_qos(rd_bytes(changes + i as u64 * 72, 72)))
        .collect();
    crate::trace!(
        "kevent_id wl={id:#x} changes={ch:?} nevents={nevents} flags={:#x}",
        a[7]
    );
    let me = my_port();
    let mut out: Vec<Kev> = Vec::new();
    let mut waits: Vec<u64> = Vec::new();
    with(|s| {
        let kq = s.workloops.entry(id).or_default();
        for c in &ch {
            let (err, seen) = if c.filter == EVFILT_WORKLOOP {
                let r = apply_workloop(&mut kq.wl, c, me, read_guest_u64);
                if let Some(w) = r.wait {
                    waits.push(w);
                }
                (r.err, r.seen)
            } else {
                (apply(kq, c), None)
            };
            if (err != 0 || c.flags & EV_RECEIPT != 0) && out.len() < nevents {
                let mut e = Kev {
                    flags: c.flags | EV_ERROR,
                    data: err as i64,
                    ..*c
                };
                if let Some(v) = seen {
                    e.ext[EV_EXTIDX_WL_VALUE] = v;
                }
                out.push(e);
            }
        }
        if waits.is_empty() && kq.notes.is_empty() && kq.wl.idle() {
            s.workloops.remove(&id);
        }
    });
    ensure_service();
    poke();
    // NOTE_WL_SYNC_WAIT: block until the knote is woken or deleted. A servicer
    // that waits stays bound: the queue it waits for is held by a sync owner,
    // which hands it over with a SYNC_WAKE.
    for ident in waits {
        let mut g = STATE.lock().unwrap();
        loop {
            let s = g.as_mut().unwrap();
            let woken = s
                .workloops
                .get(&id)
                .and_then(|kq| kq.wl.sync.get(&ident))
                .is_none_or(|k| k.woken);
            if woken {
                break;
            }
            g = CV
                .wait_timeout(g, std::time::Duration::from_millis(200))
                .unwrap()
                .0;
        }
    }
    for (i, k) in out.iter().enumerate() {
        wr_bytes(events + i as u64 * 72, &k.to_qos());
    }
    Ret::Ok(out.len() as u64)
}

static SERVICE_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The host service thread: kqueue knotes, workloops, mk_timers and the
/// workqueue's stalled constrained requests. One per process (and one again
/// in a forked child).
fn ensure_service() {
    let pid = unsafe { super::sys::getpid() };
    let start = with(|s| {
        let fresh = SERVICE_PID.swap(pid, std::sync::atomic::Ordering::Relaxed) != pid;
        let was = s.service && !fresh;
        s.service = true;
        !was
    });
    if start {
        super::thread::spawn_host("kqueue", service);
    }
}

/// An mk_timer (or itimer) was armed `due` from now. The service thread
/// recomputes its next deadline, unless it sleeps and wakes by then anyway
/// (a display link re-arms its timer every frame).
pub fn timers_changed_due(due: std::time::Duration) {
    ensure_service();
    let until = SLEEP_UNTIL.load(std::sync::atomic::Ordering::Acquire);
    if until != 0 && until <= now_mono() + due.as_nanos() as u64 {
        return;
    }
    // asleep in ppoll with the timerfd: move the timerfd, no wakeup
    if until != 0 && POLLING.load(std::sync::atomic::Ordering::Acquire) && timerfd_arm(due) {
        return;
    }
    poke();
}

/// Something about timers changed: the service thread recomputes.
pub fn timers_changed() {
    ensure_service();
    poke();
}

/// The event manager thread parked.
pub fn manager_done() {
    with(|s| s.manager_active = false);
    poke();
}

/// A workqueue thread (by its thread port) finished with the events it was given.
pub fn release_owner(port: u32) {
    let tid = port as i64;
    let changed = with(|s| {
        let mut changed = false;
        for kq in s.kqs.values_mut().chain(s.workloops.values_mut()) {
            for n in kq.notes.iter_mut() {
                if n.owner == tid || n.owner == -1 {
                    n.owner = 0;
                    changed = true;
                }
            }
        }
        changed
    });
    if changed {
        poke();
    }
}

/// Apply changes to the workqueue kqueue (from WQOPS_THREAD_KEVENT_RETURN).
pub fn workq_changes(list: u64, n: usize) {
    if list == 0 || n == 0 {
        return;
    }
    let changes: Vec<Kev> = (0..n)
        .map(|i| Kev::from_qos(rd_bytes(list + i as u64 * 72, 72)))
        .collect();
    with(|s| {
        let kq = s.kqs.entry(WORKQ_KQ).or_default();
        for c in &changes {
            apply(kq, c);
        }
    });
    ensure_service();
    poke();
}

pub fn create() -> Ret {
    // reserve a real descriptor number for the kqueue (an eventfd nobody reads)
    match sys::call(sys::nr::EVENTFD2, [0, 0x80000, 0, 0, 0, 0]) {
        Ok(fd) => {
            with(|s| s.kqs.insert(fd as i64, Kq::default()));
            Ret::Ok(fd)
        }
        Err(e) => Ret::Err(super::bsd::errno(e)),
    }
}

pub fn is_kq(fd: u64) -> bool {
    with(|s| s.kqs.contains_key(&(fd as i64)))
}

pub fn close(fd: u64) {
    if let Some(kq) = with(|s| s.kqs.remove(&(fd as i64))) {
        for n in &kq.notes {
            watch(n, false);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Abi {
    K32,
    K64,
    Qos,
}

/// kevent (363), kevent64 (369), kevent_qos (374).
pub fn kevent(n: u64, a: &[u64; 8]) -> Ret {
    let (abi, size) = match n {
        363 => (Abi::K32, 32usize),
        369 => (Abi::K64, 48),
        _ => (Abi::Qos, 72),
    };
    let (kqfd, changes, nchanges, events, nevents) =
        (a[0] as i64, a[1], a[2] as usize, a[3], a[4] as usize);
    let (flags, timeout) = match abi {
        Abi::K32 => (0u64, a[5]),
        Abi::K64 => (a[5], a[6]),
        Abi::Qos => (a[7], 0),
    };
    let kqid = if abi == Abi::Qos && flags & KEVENT_FLAG_WORKQ != 0 {
        WORKQ_KQ
    } else {
        kqfd
    };
    let decode = |p: u64| -> Kev {
        let b = rd_bytes(p, size);
        match abi {
            Abi::K32 => Kev::from32(b),
            Abi::K64 => Kev::from64(b),
            Abi::Qos => Kev::from_qos(b),
        }
    };
    let encode = |k: &Kev, p: u64| match abi {
        Abi::K32 => wr_bytes(p, &k.to32()),
        Abi::K64 => wr_bytes(p, &k.to64()),
        Abi::Qos => wr_bytes(p, &k.to_qos()),
    };
    let ch: Vec<Kev> = (0..nchanges)
        .map(|i| decode(changes + (i * size) as u64))
        .collect();
    crate::trace!("kevent kq={kqid} changes={ch:?} nevents={nevents} flags={flags:#x}");
    let mut out: Vec<Kev> = Vec::new();
    let known = with(|s| {
        if kqid == WORKQ_KQ {
            s.kqs.entry(WORKQ_KQ).or_default();
        }
        let Some(kq) = s.kqs.get_mut(&kqid) else {
            return false;
        };
        for c in &ch {
            let err = apply(kq, c);
            if (err != 0 || c.flags & EV_RECEIPT != 0) && out.len() < nevents {
                out.push(Kev {
                    flags: c.flags | EV_ERROR,
                    data: err as i64,
                    ..*c
                });
            }
        }
        true
    });
    if !known {
        return Ret::Err(9);
    }
    if kqid == WORKQ_KQ {
        ensure_service();
        poke();
    }
    let immediate = flags & KEVENT_FLAG_IMMEDIATE != 0 || kqid == WORKQ_KQ;
    let only_errors = flags & KEVENT_FLAG_ERROR_EVENTS != 0;
    if !only_errors && out.len() < nevents {
        let deadline = if immediate {
            Some(0)
        } else if timeout != 0 {
            let s = super::rd64(timeout);
            let ns = super::rd64(timeout + 8);
            Some(now_mono() + s * 1_000_000_000 + ns)
        } else {
            None
        };
        let mut g = STATE.lock().unwrap();
        loop {
            let s = g.as_mut().unwrap();
            let Some(kq) = s.kqs.get_mut(&kqid) else {
                return Ret::Err(9);
            };
            let got = collect(kq, nevents - out.len(), 0, |_| true);
            if !got.is_empty() {
                out.extend(got);
                break;
            }
            let now = now_mono();
            if deadline.is_some_and(|d| now >= d) {
                break;
            }
            let (nd, fds) = next_deadline(kq);
            let mut wait = std::time::Duration::from_millis(200);
            if let Some(d) = deadline {
                wait = wait.min(std::time::Duration::from_nanos(d - now));
            }
            if let Some(d) = nd {
                wait = wait.min(std::time::Duration::from_nanos(d.saturating_sub(now)));
            }
            if !fds.is_empty() {
                wait = wait.min(std::time::Duration::from_millis(5));
            }
            g = CV.wait_timeout(g, wait).unwrap().0;
        }
    }
    for (i, k) in out.iter().enumerate() {
        encode(k, events + (i * size) as u64);
    }
    Ret::Ok(out.len() as u64)
}

#[cfg(test)]
mod tests {
    //! The workloop protocol libdispatch drives, step by step, as kevent_id
    //! changes. Ports are thread port names; `state` is a queue's dq_state.
    use super::*;
    use std::cell::Cell;

    const WLH: u64 = 0x1000_0000;
    const BASE_WLH: u64 = 0x0000_0020_0000_0000;
    const ROLE_MASK: u64 = 0x0000_0030_0000_0000;
    const MAX_QOS_MASK: u64 = 0x0000_0007_0000_0000;
    const QOS_DEFAULT: u64 = 0x0000_0004_0000_0000;
    const ENQUEUED: u64 = 0x1;
    const UNCONTENDED_SYNC: u64 = 0x2;
    const T: u32 = 0x1103; // a dispatch_sync owner
    const W: u32 = 0x2203; // a sync waiter
    const C: u32 = 0x3303; // an async enqueuer
    const S: u32 = 0x4403; // a workqueue thread

    fn lock(port: u32) -> u64 {
        (port & !3) as u64
    }

    struct Q {
        state: Cell<u64>,
        wl: Workloop,
    }

    impl Q {
        fn new(state: u64) -> Q {
            Q {
                state: Cell::new(state),
                wl: Workloop::default(),
            }
        }
        fn addr(&self) -> u64 {
            self.state.as_ptr() as u64
        }
        fn change(&mut self, me: u32, c: Kev) -> WlResult {
            let st = self.state.get();
            apply_workloop(&mut self.wl, &c, me, |_| st)
        }
        /// _dispatch_kq_fill_workloop_event: the thread request transitions
        fn async_(&self, extra_ff: u32, extra_mask: u64) -> Kev {
            Kev {
                ident: WLH,
                filter: EVFILT_WORKLOOP,
                flags: EV_ADD | EV_ENABLE,
                fflags: NOTE_WL_THREAD_REQUEST | 0x10 | NOTE_WL_IGNORE_ESTALE | extra_ff,
                qos: 0x1500,
                udata: WLH,
                ext: [
                    0,
                    self.addr(),
                    ROLE_MASK | ENQUEUED | MAX_QOS_MASK | extra_mask,
                    self.state.get(),
                ],
                ..Default::default()
            }
        }
        fn leave(&self, ignore_estale: bool) -> Kev {
            Kev {
                ident: WLH,
                filter: EVFILT_WORKLOOP,
                flags: EV_ADD | EV_DELETE | EV_ENABLE,
                fflags: NOTE_WL_THREAD_REQUEST
                    | if ignore_estale {
                        NOTE_WL_IGNORE_ESTALE
                    } else {
                        0
                    },
                udata: WLH,
                ext: [0, self.addr(), ENQUEUED, self.state.get()],
                ..Default::default()
            }
        }
        /// _dispatch_kq_fill_workloop_sync_event
        fn sync(&self, which: &str, tid: u32) -> Kev {
            let (flags, fflags, addr) = match which {
                "wait" => (EV_ADD | EV_DISABLE, NOTE_WL_SYNC_WAIT, 0),
                "wake" => (
                    EV_ADD | EV_DISABLE,
                    NOTE_WL_SYNC_WAKE | NOTE_WL_DISCOVER_OWNER,
                    self.addr(),
                ),
                "end" => (
                    EV_DELETE | EV_ENABLE,
                    NOTE_WL_SYNC_WAKE | NOTE_WL_END_OWNERSHIP,
                    0,
                ),
                _ => unreachable!(),
            };
            Kev {
                ident: tid as u64,
                filter: EVFILT_WORKLOOP,
                flags,
                fflags,
                udata: WLH,
                ext: [0, addr, 0, self.state.get()],
                ..Default::default()
            }
        }
        /// What the kernel would hand a servicer now. Every thread request
        /// it hands out must find the queue enqueued: libdispatch's
        /// _dispatch_queue_drain_try_lock_wlh stops with "Invalid wlh state"
        /// otherwise.
        fn deliver(&mut self) -> bool {
            let mut kq = Kq {
                wl: std::mem::take(&mut self.wl),
                ..Default::default()
            };
            let evs = if wants_servicer(&kq) {
                take_delivery(&mut kq, S, 16)
            } else {
                vec![]
            };
            self.wl = kq.wl;
            let req = evs.iter().any(|e| e.fflags & NOTE_WL_THREAD_REQUEST != 0);
            if req {
                assert!(
                    self.state.get() & ENQUEUED != 0,
                    "BUG IN LIBDISPATCH: Invalid wlh state: a servicer got a thread \
                     request for dq_state {:#x}",
                    self.state.get()
                );
            }
            req
        }
    }

    /// Sync owner T hands the queue to waiter W while an async enqueue is
    /// pending. T takes the queue off its workloop (clears ENQUEUED) before
    /// it deletes the thread request: no servicer may get the request in
    /// between ("Invalid wlh state", 1 in 10 app runs before this model).
    #[test]
    fn a_sync_owner_holds_back_the_thread_request() {
        let mut q = Q::new(BASE_WLH | lock(T) | QOS_DEFAULT);
        // T got the queue from an earlier waiter hand-off: SYNC_WAKE names it owner
        assert_eq!(q.change(C, q.sync("wake", T)).err, 0);
        assert_eq!(q.wl.owner, T);
        // C enqueues an async item while T holds the lock
        q.state.set(q.state.get() | ENQUEUED);
        assert_eq!(q.change(C, q.async_(0, 0)).err, 0);
        assert!(q.wl.request_active);
        assert!(
            !q.deliver(),
            "a servicer was brought up while T owns the queue"
        );
        // W waits for the queue
        assert_eq!(q.change(W, q.sync("wait", W)).wait, Some(W as u64));
        // T drains C's item, then hands the lock to W with nothing after it:
        // _dispatch_lane_drain_barrier_waiter clears ENQUEUED first...
        q.state.set(BASE_WLH | lock(W));
        assert!(
            !q.deliver(),
            "stale thread request delivered between the clear and the delete"
        );
        // ...then _dispatch_event_loop_wake_owner: LEAVE_FROM_TRANSFER, SYNC_WAKE(W), SYNC_END(T)
        assert_eq!(q.change(T, q.leave(true)).err, 0);
        assert_eq!(q.change(T, q.sync("wake", W)).err, 0);
        assert_eq!(q.change(T, q.sync("end", T)).err, 0);
        assert!(q.wl.request.is_none());
        assert_eq!(q.wl.owner, W);
        assert!(q.wl.sync[&(W as u64)].woken);
        // W finishes: end_ownership with SYNC_END(W)
        q.state.set(BASE_WLH);
        assert_eq!(q.change(W, q.sync("end", W)).err, 0);
        assert_eq!(q.wl.owner, 0);
        assert!(!q.deliver());
        assert!(q.wl.idle());
    }

    /// An uncontended dispatch_sync owner (no kernel call to take the lock)
    /// is discovered by the enqueuer's thread request; the servicer comes
    /// only once the owner leaves and the queue is still enqueued.
    #[test]
    fn the_servicer_comes_when_the_owner_leaves() {
        let mut q = Q::new(BASE_WLH | lock(T) | UNCONTENDED_SYNC);
        q.state.set(q.state.get() | ENQUEUED | QOS_DEFAULT);
        let r = q.change(C, q.async_(NOTE_WL_DISCOVER_OWNER, UNCONTENDED_SYNC));
        assert_eq!(r.err, 0);
        assert_eq!(q.wl.owner, T);
        assert!(!q.deliver());
        // barrier complete: ensure_ownership, unlock, end_ownership
        let mut ensure = q.sync("wake", T);
        ensure.ext[EV_EXTIDX_WL_VALUE] = T as u64;
        assert_eq!(q.change(T, ensure).err, 0);
        q.state.set(BASE_WLH | ENQUEUED | QOS_DEFAULT);
        assert_eq!(q.change(T, q.async_(0, 0)).err, 0); // ASYNC_FROM_SYNC
        assert_eq!(q.change(T, q.sync("end", T)).err, 0);
        assert_eq!(q.wl.owner, 0);
        assert!(q.deliver());
        assert_eq!(q.wl.bind, Bind::Bound(S));
        // bound: no second servicer, even when the request is touched again
        assert_eq!(q.change(C, q.async_(0, 0)).err, 0);
        assert!(!q.deliver());
    }

    /// dispatch_resume takes the lock of a queue that is enqueued (and has a
    /// thread request out), finds it suspended again and takes it off its
    /// workloop. A servicer that was requested before must find nothing when
    /// it runs.
    #[test]
    fn a_servicer_requested_before_an_owner_appeared_gets_nothing() {
        let mut q = Q::new(BASE_WLH | ENQUEUED | QOS_DEFAULT);
        assert_eq!(q.change(C, q.async_(0, 0)).err, 0);
        let mut kq = Kq {
            wl: std::mem::take(&mut q.wl),
            ..Default::default()
        };
        assert!(wants_servicer(&kq));
        kq.wl.bind = Bind::Pending; // queued for a workqueue thread
        q.wl = kq.wl;
        // the resumer takes the lock (uncontended) and ensures its ownership
        q.state.set(q.state.get() | lock(T) | UNCONTENDED_SYNC);
        let mut ensure = q.sync("wake", T);
        ensure.ext[EV_EXTIDX_WL_VALUE] = T as u64;
        assert_eq!(q.change(T, ensure).err, 0);
        assert_eq!(q.wl.owner, T);
        // suspended again: it clears ENQUEUED and unlocks
        q.state.set(0x0400_0000_0000_0000 | BASE_WLH);
        // the workqueue thread runs now
        let mut kq = Kq {
            wl: std::mem::take(&mut q.wl),
            ..Default::default()
        };
        assert!(take_delivery(&mut kq, S, 16).is_empty());
        assert_eq!(kq.wl.bind, Bind::None);
        q.wl = kq.wl;
        // end_ownership: LEAVE_FROM_SYNC, SYNC_END
        assert_eq!(q.change(T, q.leave(true)).err, 0);
        assert_eq!(q.change(T, q.sync("end", T)).err, 0);
        assert!(!q.deliver());
        assert!(q.wl.idle());
    }

    /// The servicer drained the queue and leaves (ASYNC_LEAVE), but C
    /// enqueued again in between: the delete is stale. XNU hands the error
    /// back to the still-bound servicer, which drains again; no second
    /// servicer may take the request meanwhile.
    #[test]
    fn a_stale_leave_goes_back_to_the_bound_servicer() {
        let mut q = Q::new(BASE_WLH | ENQUEUED | QOS_DEFAULT);
        assert_eq!(q.change(C, q.async_(0, 0)).err, 0);
        assert!(q.deliver());
        assert_eq!(q.wl.bind, Bind::Bound(S));
        // S drained and cleared ENQUEUED; its LEAVE is built from that state
        q.state.set(BASE_WLH);
        let leave = q.leave(false);
        // C enqueues again and touches the request before S returns
        q.state.set(BASE_WLH | ENQUEUED | QOS_DEFAULT);
        assert_eq!(q.change(C, q.async_(0, 0)).err, 0);
        assert!(!q.deliver(), "a second servicer while S is bound");
        // S returns with its LEAVE: refused, back to S with the state it saw
        let r = q.change(S, leave);
        assert_eq!(
            (r.err, r.seen),
            (ESTALE, Some(BASE_WLH | ENQUEUED | QOS_DEFAULT))
        );
        assert!(q.wl.request.is_some() && q.wl.request_active);
        assert_eq!(q.wl.bind, Bind::Bound(S));
    }

    #[test]
    fn a_servicer_is_never_the_owner() {
        let mut q = Q::new(BASE_WLH | lock(S) | ENQUEUED);
        q.wl.bind = Bind::Bound(S);
        assert_eq!(q.change(C, q.sync("wake", S)).err, 0);
        assert_eq!(q.wl.owner, 0);
    }

    #[test]
    fn a_wake_before_its_wait_is_kept_until_sync_end() {
        let mut q = Q::new(BASE_WLH | lock(W));
        assert_eq!(q.change(T, q.sync("wake", W)).err, 0);
        assert_eq!(q.change(W, q.sync("wait", W)).wait, None);
        assert_eq!(q.change(W, q.sync("end", W)).err, 0);
        assert!(!q.wl.sync.contains_key(&(W as u64)));
        // a second SYNC_END finds nothing: libdispatch's cancel_waiter redrives on ENOENT
        assert_eq!(q.change(W, q.sync("end", W)).err, ENOENT);
        // and a later wait by the same thread blocks again
        assert_eq!(q.change(W, q.sync("wait", W)).wait, Some(W as u64));
    }

    #[test]
    fn deleting_an_unwoken_wait_releases_the_waiter() {
        let mut q = Q::new(BASE_WLH | lock(T));
        assert_eq!(q.change(W, q.sync("wait", W)).wait, Some(W as u64));
        assert_eq!(q.change(T, q.sync("end", W)).err, 0);
        assert!(!q.wl.sync.contains_key(&(W as u64)));
    }

    #[test]
    fn stale_changes_change_nothing_but_ownership() {
        let mut q = Q::new(BASE_WLH | ENQUEUED);
        let req = q.async_(0, 0);
        // the queue was drained before the request arrived: not attached
        q.state.set(BASE_WLH);
        assert_eq!(q.change(C, req).err, 0);
        assert!(q.wl.request.is_none());
        // a stale delete without IGNORE_ESTALE reports ESTALE and the value it saw
        q.state.set(BASE_WLH | ENQUEUED);
        q.change(C, q.async_(0, 0));
        let mut leave = q.leave(false);
        leave.ext[EV_EXTIDX_WL_VALUE] = BASE_WLH;
        let r = q.change(S, leave);
        assert_eq!((r.err, r.seen), (ESTALE, Some(BASE_WLH | ENQUEUED)));
        assert!(q.wl.request.is_some());
        // END_OWNERSHIP from the owner applies even when the change is stale
        q.wl.owner = T;
        let mut retarget = q.leave(true);
        retarget.fflags |= NOTE_WL_END_OWNERSHIP;
        retarget.ext[EV_EXTIDX_WL_VALUE] = 0;
        retarget.ext[EV_EXTIDX_WL_MASK] = !0;
        assert_eq!(q.change(T, retarget).err, 0);
        assert_eq!(q.wl.owner, 0);
        assert!(q.wl.request.is_some());
    }
}
