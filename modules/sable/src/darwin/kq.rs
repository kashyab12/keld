//! kqueue: kevent, kevent64, kevent_qos and the workqueue kqueue that
//! libdispatch's event manager and dispatch sources run on.
//!
//! Filters: EVFILT_USER, EVFILT_MACHPORT, EVFILT_TIMER, EVFILT_READ/WRITE.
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
    disabled: bool,
    fired: bool,
    deadline_ns: Option<u64>,
    period_ns: u64,
    owner: i32, // workq thread currently handling it
}

#[derive(Default)]
struct Kq {
    notes: Vec<Knote>,
    /// Workloop kqueues (kevent_id): the pending thread request, whether a
    /// servicer thread currently owns the workloop, and sync waiters.
    workloop: bool,
    request: Option<Kev>,
    /// The thread request is EV_CLEAR: delivered once per attach/touch.
    request_active: bool,
    servicer: bool,
    /// The servicer's Linux tid once a thread has taken the delivery (0 before).
    servicer_tid: i32,
    sync: HashMap<u64, Sync>,
}

#[derive(Default, Clone, Copy)]
struct Sync {
    waiting: bool,
    woken: bool,
}

pub const EVFILT_WORKLOOP: i16 = -17;
const NOTE_WL_THREAD_REQUEST: u32 = 0x1;
const NOTE_WL_SYNC_WAIT: u32 = 0x4;
const NOTE_WL_SYNC_WAKE: u32 = 0x8;
const NOTE_WL_SYNC_IPC: u32 = 0x8000_0000;

struct State {
    kqs: HashMap<i64, Kq>,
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
        service: false,
        manager_active: false,
    });
    f(s)
}

/// Something changed (a message was queued, a knote was added): re-check.
pub fn poke() {
    CV.notify_all();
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

/// EVFILT_WORKLOOP changes. Returns (error, block_until_woken_ident).
const NOTE_WL_IGNORE_ESTALE: u32 = 0x100;
const EV_EXTIDX_WL_ADDR: usize = 1;
const EV_EXTIDX_WL_MASK: usize = 2;
const EV_EXTIDX_WL_VALUE: usize = 3;
const ESTALE: i32 = 70;

fn apply_workloop(kq: &mut Kq, c: &Kev) -> (i32, Option<u64>) {
    let del = c.flags & EV_DELETE != 0;
    if c.fflags & NOTE_WL_SYNC_IPC != 0 {
        return (0, None);
    }
    // XNU (filt_wlupdate) applies a workloop change only if the queue state
    // word libdispatch names still holds the value the change was made for:
    // (*ext[ADDR] & ext[MASK]) == (ext[VALUE] & ext[MASK]), read under the
    // workloop lock.
    // Otherwise the change is stale: ESTALE, or silently dropped with
    // NOTE_WL_IGNORE_ESTALE. Arming a stale thread request makes libdispatch
    // service a workloop it no longer has enqueued ("Invalid wlh state").
    // A wake is never refused: dropping one leaves its waiter blocked for
    // good (dispatch_async_and_wait stuck in _dispatch_event_loop_wait_for_ownership).
    // A refused thread request or wait is safe: libdispatch rereads its state.
    let addr = c.ext[EV_EXTIDX_WL_ADDR];
    static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let check = *CHECK.get_or_init(|| std::env::var("SABLE_WL_ESTALE").as_deref() != Ok("0"));
    if check && addr != 0 && c.fflags & NOTE_WL_SYNC_WAKE == 0 {
        let now = unsafe { std::ptr::read_volatile(addr as *const u64) };
        let mask = c.ext[EV_EXTIDX_WL_MASK];
        if now & mask != c.ext[EV_EXTIDX_WL_VALUE] & mask {
            crate::trace!(
                "kq: stale workloop change {:#x} on {:#x}: state {now:#x}, expected {:#x} under {:#x}",
                c.fflags,
                c.ident,
                c.ext[EV_EXTIDX_WL_VALUE],
                mask
            );
            return (
                if c.fflags & NOTE_WL_IGNORE_ESTALE != 0 {
                    0
                } else {
                    ESTALE
                },
                None,
            );
        }
    }
    if c.fflags & NOTE_WL_THREAD_REQUEST != 0 {
        if del {
            kq.request = None;
            kq.request_active = false;
        } else {
            kq.request = Some(*c);
            kq.request_active = true;
        }
        return (0, None);
    }
    if c.fflags & NOTE_WL_SYNC_WAIT != 0 {
        if del {
            kq.sync.remove(&c.ident);
            return (0, None);
        }
        let st = kq.sync.entry(c.ident).or_default();
        if st.woken {
            kq.sync.remove(&c.ident);
            return (0, None);
        }
        st.waiting = true;
        return (0, Some(c.ident));
    }
    if c.fflags & NOTE_WL_SYNC_WAKE != 0 {
        // wake the waiter whose ident this is (or pre-wake it)
        // A wake that arrives before its wait (the drainer ran the item first)
        // is kept until that wait consumes it, even with EV_DELETE: dropping it
        // left dispatch_async_and_wait blocked for good. A wake nobody waits
        // for again only makes a later wait on the same ident return early,
        // and libdispatch rechecks ownership after every wait.
        let st = kq.sync.entry(c.ident).or_default();
        st.woken = true;
        let _ = del;
        return (0, None);
    }
    (0, None)
}

/// Apply one change; returns an error code for EV_ERROR receipts.
fn apply(kq: &mut Kq, c: &Kev) -> i32 {
    if c.filter == EVFILT_WORKLOOP {
        return apply_workloop(kq, c).0;
    }
    let idx = kq.notes.iter().position(|n| matches(n, c));
    if c.flags & EV_DELETE != 0 {
        return match idx {
            Some(i) => {
                kq.notes.remove(i);
                0
            }
            None => 2,
        };
    }
    let i = match idx {
        Some(i) => i,
        None if c.flags & EV_ADD != 0 => {
            kq.notes.push(Knote {
                kev: *c,
                disabled: false,
                fired: false,
                deadline_ns: None,
                period_ns: 0,
                owner: 0,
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

fn fd_ready(fd: u64, write: bool) -> Option<i64> {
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
    if write {
        return Some(65536);
    }
    let mut n = 0i32;
    let _ = sys::call(
        sys::nr::IOCTL,
        [fd, 0x541B, &mut n as *mut i32 as u64, 0, 0, 0],
    );
    Some(n.max(if revents & 0x10 != 0 { 0 } else { 1 }) as i64)
}

/// If the knote is ready, the event to report.
fn ready(n: &Knote, now: u64) -> Option<Kev> {
    if n.disabled || n.owner != 0 {
        return None;
    }
    let mut ev = n.kev;
    // EV_VANISHED on input only asks to be told; it is reported only when a port really vanished
    ev.flags &= !(EV_ADD | EV_ENABLE | EV_DELETE | EV_DISABLE | EV_RECEIPT | 0x200);
    match n.kev.filter {
        EVFILT_USER => n.fired.then_some(ev),
        EVFILT_TIMER => match n.deadline_ns {
            Some(d) if now >= d => {
                ev.data = 1;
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
            let d = fd_ready(n.kev.ident, n.kev.filter == EVFILT_WRITE)?;
            ev.data = d;
            Some(ev)
        }
        _ => None,
    }
}

/// After reporting an event: one-shot, dispatch and clear semantics.
fn consumed(kq: &mut Kq, i: usize, owner: i32) -> bool {
    let n = &mut kq.notes[i];
    let f = n.kev.flags;
    if f & EV_ONESHOT != 0 {
        kq.notes.remove(i);
        return true;
    }
    if f & EV_DISPATCH != 0 {
        n.disabled = true;
    }
    if f & EV_CLEAR != 0 && n.kev.filter == EVFILT_USER {
        n.fired = false;
    }
    if n.kev.filter == EVFILT_TIMER {
        n.deadline_ns = if n.period_ns > 0 {
            Some(now_mono() + n.period_ns)
        } else {
            None
        };
    }
    if owner != 0 && f & (EV_DISPATCH | EV_CLEAR) == 0 && n.kev.filter == EVFILT_MACHPORT {
        // level-triggered: hold it until the handling thread returns
        n.owner = owner;
    }
    false
}

fn collect(kq: &mut Kq, max: usize, owner: i32, filter: impl Fn(&Knote) -> bool) -> Vec<Kev> {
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

fn next_deadline(kq: &Kq) -> (Option<u64>, bool) {
    let mut d: Option<u64> = None;
    let mut fds = false;
    for n in &kq.notes {
        if n.disabled || n.owner != 0 {
            continue;
        }
        if let Some(t) = n.deadline_ns {
            d = Some(d.map_or(t, |x: u64| x.min(t)));
        }
        if matches!(n.kev.filter, EVFILT_READ | EVFILT_WRITE) {
            fds = true;
        }
    }
    (d, fds)
}

/// The service thread: deliver ready workqueue-kqueue events to workqueue threads.
fn service() {
    let mut g = STATE.lock().unwrap();
    loop {
        let s = g.as_mut().unwrap();
        let mut wait = std::time::Duration::from_millis(500);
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
            if fds {
                wait = wait.min(std::time::Duration::from_millis(5));
            }
        }
        // workloops: one servicer at a time, carrying the thread request and ready knotes
        let s = g.as_mut().unwrap();
        let mut deliveries = Vec::new();
        for (id, kq) in s.kqs.iter_mut() {
            if !kq.workloop || kq.servicer {
                continue;
            }
            let mut evs: Vec<Kev> = Vec::new();
            if let (Some(r), true) = (kq.request, kq.request_active) {
                let mut e = r;
                e.flags &= !(EV_ADD | EV_ENABLE | EV_DELETE | EV_DISABLE | EV_RECEIPT);
                evs.push(e);
                kq.request_active = false;
            }
            evs.extend(collect(kq, 16 - evs.len(), 0, |_| true));
            if !evs.is_empty() {
                kq.servicer = true;
                kq.servicer_tid = 0;
                deliveries.push((*id, evs));
            } else {
                let (d, fds) = next_deadline(kq);
                if let Some(d) = d {
                    wait = wait.min(std::time::Duration::from_nanos(
                        d.saturating_sub(now_mono()),
                    ));
                }
                if fds {
                    wait = wait.min(std::time::Duration::from_millis(5));
                }
            }
        }
        if !deliveries.is_empty() {
            drop(g);
            for (id, evs) in deliveries {
                crate::trace!(
                    "kq: deliver {} events to a servicer for workloop {id:#x}: {evs:?}",
                    evs.len()
                );
                super::thread::wq_deliver_workloop(id, evs);
            }
            g = STATE.lock().unwrap();
            continue;
        }
        g = CV.wait_timeout(g, wait).unwrap().0;
    }
}

/// A workloop servicer returned (WQOPS_THREAD_WORKLOOP_RETURN) with its changes.
/// A workqueue thread took the delivery for workloop `id`.
pub fn servicer_started(id: i64, tid: i32) {
    with(|s| {
        if let Some(kq) = s.kqs.get_mut(&id) {
            if kq.servicer && kq.servicer_tid == 0 {
                kq.servicer_tid = tid;
            }
        }
    });
}

pub fn workloop_return(id: i64, list: u64, n: usize) {
    crate::trace!("kq: servicer returned from workloop {id:#x} with {n} changes");
    let changes: Vec<Kev> = if list == 0 {
        vec![]
    } else {
        (0..n)
            .map(|i| Kev::from_qos(rd_bytes(list + i as u64 * 72, 72)))
            .collect()
    };
    with(|s| {
        if let Some(kq) = s.kqs.get_mut(&id) {
            for c in &changes {
                apply(kq, c);
            }
            // only the current servicer ends servicing: one that blocked in
            // a sync wait gave it up (see kevent_id)
            let me = unsafe { super::sys::gettid() };
            if kq.servicer_tid == me || kq.servicer_tid == 0 {
                kq.servicer = false;
                kq.servicer_tid = 0;
            }
        }
    });
    poke();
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
    let mut out: Vec<Kev> = Vec::new();
    let mut waits: Vec<u64> = Vec::new();
    with(|s| {
        let kq = s.kqs.entry(id).or_default();
        kq.workloop = true;
        for c in &ch {
            let (err, wait) = if c.filter == EVFILT_WORKLOOP {
                apply_workloop(kq, c)
            } else {
                (apply(kq, c), None)
            };
            if let Some(w) = wait {
                waits.push(w);
                // The workloop's own servicer waiting for ownership of one of
                // its queues stops servicing it, so a thread request for the
                // queue it waits on can go to another thread (otherwise both
                // wait for each other: dispatch_async_and_wait from inside a
                // workloop's drain never returned).
                let me = unsafe { super::sys::gettid() };
                if kq.servicer && kq.servicer_tid == me {
                    kq.servicer = false;
                    kq.servicer_tid = 0;
                }
            }
            if (err != 0 || c.flags & EV_RECEIPT != 0) && out.len() < nevents {
                out.push(Kev {
                    flags: c.flags | EV_ERROR,
                    data: err as i64,
                    ..*c
                });
            }
        }
    });
    ensure_service();
    poke();
    // NOTE_WL_SYNC_WAIT: block this thread until a SYNC_WAKE for its ident
    for ident in waits {
        let mut g = STATE.lock().unwrap();
        loop {
            let s = g.as_mut().unwrap();
            let kq = s.kqs.get_mut(&id).unwrap();
            match kq.sync.get(&ident) {
                Some(st) if !st.woken => {}
                _ => {
                    kq.sync.remove(&ident);
                    break;
                }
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

fn ensure_service() {
    let start = with(|s| {
        let was = s.service;
        s.service = true;
        !was
    });
    if start {
        super::thread::spawn_host("kqueue", service);
    }
}

/// The event manager thread parked.
pub fn manager_done() {
    with(|s| s.manager_active = false);
    poke();
}

/// A workqueue thread finished with the events it was given.
pub fn release_owner(tid: i32) {
    with(|s| {
        for kq in s.kqs.values_mut() {
            for n in kq.notes.iter_mut() {
                if n.owner == tid || n.owner == -1 {
                    n.owner = 0;
                }
            }
        }
    });
    poke();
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
    match sys::call(19, [0, 0x80000, 0, 0, 0, 0]) {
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
    with(|s| s.kqs.remove(&(fd as i64)));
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
            if fds {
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
