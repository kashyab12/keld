//! Mach traps (x16 < 0), an in-process port table, message queues, and a MIG
//! server for the kernel objects a process talks to (task, thread, host,
//! semaphores). One task, one IPC space: port names are global.

use super::trap::Frame;
use super::{Ret, mem, rd32, rd64, sys, wr_bytes, wr32, wr64};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};

pub const TASK: u32 = 0x103;
pub const HOST: u32 = 0x203;
pub const BOOTSTRAP: u32 = 0x303_0000 | 0x3;
pub const KERN_SUCCESS: u32 = 0;
pub const KERN_INVALID_ADDRESS: u32 = 1;
pub const KERN_PROTECTION_FAILURE: u32 = 2;
pub const KERN_NO_SPACE: u32 = 3;
pub const KERN_INVALID_ARGUMENT: u32 = 4;
pub const KERN_FAILURE: u32 = 5;
pub const KERN_ABORTED: u32 = 14;
pub const KERN_NOT_SUPPORTED: u32 = 46;
pub const KERN_INVALID_NAME: u32 = 15;
pub const KERN_INVALID_RIGHT: u32 = 17;
pub const KERN_OPERATION_TIMED_OUT: u32 = 49;
pub const KERN_NOT_IN_SET: u32 = 12;
pub const MACH_SEND_INVALID_DEST: u32 = 0x1000_0003;
pub const MACH_SEND_TIMED_OUT: u32 = 0x1000_0004;
pub const MACH_RCV_TIMED_OUT: u32 = 0x1000_4003;
pub const MACH_RCV_INVALID_NAME: u32 = 0x1000_4002;
pub const MACH_RCV_TOO_LARGE: u32 = 0x1000_4004;
pub const MACH_RCV_INTERRUPTED: u32 = 0x1000_4005;
pub const MIG_BAD_ID: i32 = -303;

pub struct Sema {
    pub count: Mutex<i64>,
    pub cv: Condvar,
}

/// The kernel keeps a bridged sender's audit identity with its message,
/// including while a short receive buffer leaves it queued.
#[derive(Clone, Debug)]
pub struct QueuedMessage {
    pub bytes: Vec<u8>,
    sender: Option<Arc<[u32; 8]>>,
}

impl From<Vec<u8>> for QueuedMessage {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            sender: None,
        }
    }
}

#[derive(Clone)]
pub enum Kind {
    Task,
    Host,
    Thread(i32),
    Receive,
    PortSet(Vec<u32>),
    Semaphore(Arc<Sema>),
    Timer,
    Voucher,
    MemoryEntry,
    Clock,
    /// The task's bootstrap port, served by Sable's launchd (launchd.rs).
    Bootstrap,
    /// A system service Sable provides in-process (services.rs).
    Service(String),
    /// A listener that accepts connections and drops every message: for
    /// system services a UIKit app must be able to connect to but that
    /// Sable does not implement yet (services.rs SINKS).
    Sink(String),
    /// A connection accepted by a Sink: requests carrying a reply port get an
    /// empty XPC dictionary back, so synchronous calls return (with nothing).
    SinkPeer(String),
    DeadName,
    /// A send right to a port in another Sable process (a system daemon or
    /// one of its clients), reached through the bridge (bridge.rs): `conn`
    /// is the connection, `peer` the port's name there, or with `moved` the
    /// name it had here before its receive right moved there.
    Remote {
        conn: u32,
        peer: u32,
        moved: bool,
    },
    /// A send-once right to a port (its own name, as in XNU): sending
    /// through it or deallocating it consumes it (ports.rs).
    SendOnce(u32),
}

pub struct Port {
    pub kind: Kind,
    /// A local or bridged MAP_MEM_VM_COPY right owns the captured bytes.
    pub entry: Option<mem::MemoryEntry>,
    pub queue: VecDeque<QueuedMessage>,
    pub context: u64,
    /// Port sets this port belongs to (a port may be in several).
    pub sets: Vec<u32>,
    pub seqno: u32,
    pub timer_gen: u64,
    /// Rights accounting, as XNU's (ports.rs). Only for receive rights the
    /// guest allocated: every send right to those is made by this task, so
    /// counts can be exact; other ports keep lenient defaults.
    pub tracked: bool,
    /// send-right user references held under this name
    pub srefs: u32,
    /// dead-name user references (a DeadName left by a destroyed receive right)
    pub drefs: u32,
    /// make-send count
    pub mscount: u32,
    /// send rights carried by queued messages
    pub transit: u32,
    /// send-once rights outstanding (SendOnce names)
    pub sorights: u32,
    /// no-senders request: the notification port
    pub nsreq: Option<u32>,
    /// dead-name requests: notification ports
    pub dnreqs: Vec<u32>,
    /// queue limit set with MACH_PORT_LIMITS_INFO or MPO_QLIMIT (0: unlimited)
    pub qlimit: u32,
}

pub static OOL_COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static OOL_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// SABLE_MACH_STATS: ports, queued messages and bytes, and the deepest queues.
pub fn stats() -> String {
    with(|s| {
        let mut q: Vec<(usize, usize, u32, String)> = s
            .ports
            .iter()
            .filter(|(_, p)| !p.queue.is_empty())
            .map(|(n, p)| {
                (
                    p.queue.len(),
                    p.queue.iter().map(|m| m.bytes.len()).sum(),
                    *n,
                    format!("{:?}", std::mem::discriminant(&p.kind)),
                )
            })
            .collect();
        q.sort_by_key(|x| std::cmp::Reverse(x.0));
        let (msgs, bytes) = q.iter().fold((0, 0), |a, x| (a.0 + x.0, a.1 + x.1));
        let top: Vec<String> = q
            .iter()
            .take(5)
            .map(|(c, b, n, k)| format!("{n:#x}:{c} msgs/{b} B {k}"))
            .collect();
        format!(
            "mach: {} ports, {msgs} queued messages ({bytes} B); OOL copies {} ({} B); deepest {}",
            s.ports.len(),
            OOL_COPIES.load(std::sync::atomic::Ordering::Relaxed),
            OOL_BYTES.load(std::sync::atomic::Ordering::Relaxed),
            top.join(", ")
        )
    })
}

pub struct Space {
    pub ports: HashMap<u32, Port>,
    pub next: u32,
}

pub static SPACE: Mutex<Option<Space>> = Mutex::new(None);
pub static MSG_CV: Condvar = Condvar::new();

pub fn with<R>(f: impl FnOnce(&mut Space) -> R) -> R {
    let mut g = SPACE.lock().unwrap();
    let s = g.get_or_insert_with(|| {
        let mut ports = HashMap::new();
        ports.insert(TASK, Port::new(Kind::Task));
        ports.insert(HOST, Port::new(Kind::Host));
        ports.insert(BOOTSTRAP, Port::new(Kind::Bootstrap));
        Space { ports, next: 3 }
    });
    f(s)
}

impl Port {
    pub fn new(kind: Kind) -> Port {
        Port {
            kind,
            entry: None,
            queue: VecDeque::new(),
            context: 0,
            sets: Vec::new(),
            seqno: 0,
            timer_gen: 0,
            tracked: false,
            srefs: 0,
            drefs: 0,
            mscount: 0,
            transit: 0,
            sorights: 0,
            nsreq: None,
            dnreqs: Vec::new(),
            qlimit: 0,
        }
    }
}

/// For SABLE_KSTATS: ports by kind, with queued messages and bytes.
pub fn port_kinds() -> String {
    with(|s| {
        let mut by: std::collections::BTreeMap<&'static str, (u64, u64, u64)> = Default::default();
        for p in s.ports.values() {
            let k = match &p.kind {
                Kind::MemoryEntry => "memory-entry",
                Kind::Task => "task",
                Kind::Host => "host",
                Kind::Thread(_) => "thread",
                Kind::Receive => "receive",
                Kind::PortSet(_) => "set",
                Kind::Semaphore(_) => "sema",
                Kind::Timer => "timer",
                Kind::Voucher => "voucher",
                Kind::Clock => "clock",
                Kind::Bootstrap => "bootstrap",
                Kind::Service(_) => "service",
                Kind::Sink(_) => "sink",
                Kind::SinkPeer(_) => "sinkpeer",
                Kind::DeadName => "dead",
                Kind::Remote { .. } => "remote",
                Kind::SendOnce(_) => "send_once",
            };
            let e = by.entry(k).or_default();
            e.0 += 1;
            e.1 += p.queue.len() as u64;
            e.2 += p.queue.iter().map(|m| m.bytes.len() as u64).sum::<u64>();
        }
        let mut out = format!("ports {}", s.ports.len());
        for (k, (n, q, b)) in by {
            out += &format!(" {k}={n}");
            if q > 0 {
                out += &format!("(q{q}/{b}B)");
            }
        }
        out
    })
}

impl Space {
    pub fn alloc(&mut self, kind: Kind) -> u32 {
        let name = (self.next << 8) | 3;
        self.next += 1;
        self.ports.insert(name, Port::new(kind));
        name
    }
}

pub fn new_port(kind: Kind) -> u32 {
    with(|s| s.alloc(kind))
}

/// The calling thread's kernel port.
pub fn thread_port() -> u32 {
    let p = super::cur(|t| t.port);
    if p != 0 {
        return p;
    }
    let tid = unsafe { sys::gettid() };
    let p = new_port(Kind::Thread(tid));
    super::cur(|t| t.port = p);
    p
}

fn args(frame: &Frame) -> [u64; 8] {
    std::array::from_fn(|i| frame.x(i))
}

pub fn trap(n: u64, frame: &mut Frame) -> Ret {
    let a = args(frame);
    let r = trap_inner(n, &a, frame);
    if super::TRACE.load(std::sync::atomic::Ordering::Relaxed) && n != 47 && n != 31 {
        let v = match &r {
            Ret::Raw(v) => format!("{v:#x}"),
            _ => "?".into(),
        };
        super::log(&format!(
            "mach -{n} {}({:#x}, {:#x}, {:#x}, {:#x}) = {v}",
            super::names::mach(n),
            a[0],
            a[1],
            a[2],
            a[3]
        ));
    }
    r
}

fn kr(v: u32) -> Ret {
    Ret::Raw(v as u64)
}

fn trap_inner(n: u64, a: &[u64; 8], frame: &mut Frame) -> Ret {
    super::note("mach", -(n as i64), true);
    match n {
        3 | 4 => Ret::Raw(super::commpage::abs_time()),
        10 => {
            // mach_vm_allocate(target, *addr, size, flags)
            kr(vm_allocate(a[1], a[2], a[3] as u32, 0))
        }
        11 => {
            // mach_vm_purgable_control(task, addr, control, *state): Sable keeps
            // no purgeable memory, so nothing is ever volatile or purged; get and
            // set report "non-volatile" (VM_PURGABLE_NONVOLATILE = 0).
            if a[3] != 0 {
                wr32(a[3], 0);
            }
            kr(KERN_SUCCESS)
        }
        12 => {
            if a[2] != 0 {
                let _ = mem::unmap(a[1] & !0xfff, mem::round_up(a[2] + (a[1] & 0xfff), 0x1000));
            }
            kr(KERN_SUCCESS)
        }
        14 => {
            // mach_vm_protect(target, addr, size, set_max, prot)
            kr(vm_protect(a[1], a[2], a[3] != 0, a[4] as i32))
        }
        15 => {
            // mach_vm_map(target, *addr, size, mask, flags, cur_prot)
            kr(vm_allocate(a[1], a[2], a[4] as u32, a[3]))
        }
        16 => {
            // mach_port_allocate(task, right, *name)
            let kind = match a[1] {
                1 => Kind::Receive,
                3 => Kind::PortSet(vec![]),
                4 => Kind::DeadName,
                _ => return kr(KERN_INVALID_ARGUMENT),
            };
            let name = new_port(kind);
            if a[1] == 1 {
                super::ports::track(name);
            }
            wr32(a[2], name);
            kr(KERN_SUCCESS)
        }
        18 => kr(super::ports::deallocate(a[1] as u32)),
        // insert_right(task, name, poly, disposition)
        21 => kr(super::ports::insert_right(
            a[1] as u32,
            a[2] as u32,
            a[3] as u32,
        )),
        41 | 42 => {
            // mach_port_guard(task, name, guard, strict) sets the port's context to the
            // guard (libdispatch keeps its reply bookkeeping there); unguard clears it
            let ctx = if n == 41 { a[2] } else { 0 };
            with(|s| {
                if let Some(p) = s.ports.get_mut(&(a[1] as u32)) {
                    p.context = ctx;
                }
            });
            kr(KERN_SUCCESS)
        }
        // mach_port_mod_refs(task, name, right, delta)
        19 => kr(super::ports::mod_refs(
            a[1] as u32,
            a[2] as u32,
            a[3] as i32,
        )),
        20 => kr(set_membership(a[1] as u32, a[2] as u32, Membership::Move)),
        22 => kr(set_membership(a[1] as u32, a[2] as u32, Membership::Insert)),
        23 => kr(set_membership(
            a[1] as u32,
            a[2] as u32,
            Membership::Extract,
        )),
        24 => {
            // mach_port_construct(task, options*, context, *name):
            // options { flags, mpl_qlimit, reserved[2] }
            let flags = rd32(a[1]);
            let name = new_port(Kind::Receive);
            with(|s| {
                let p = s.ports.get_mut(&name).unwrap();
                p.context = a[2];
                p.tracked = true;
                if flags & 0x2 != 0 {
                    // MPO_QLIMIT
                    p.qlimit = rd32(a[1] + 4).clamp(1, 1024);
                }
                if flags & 0x10 != 0 {
                    // MPO_INSERT_SEND_RIGHT
                    p.srefs = 1;
                    p.mscount = 1;
                }
            });
            wr32(a[3], name);
            kr(KERN_SUCCESS)
        }
        25 => {
            // mach_port_destruct(task, name, srdelta, guard)
            let name = a[1] as u32;
            if a[2] as i32 != 0 {
                let _ =
                    super::ports::mod_refs(name, super::ports::MACH_PORT_RIGHT_SEND, a[2] as i32);
            }
            kr(super::ports::mod_refs(
                name,
                super::ports::MACH_PORT_RIGHT_RECEIVE,
                -1,
            ))
        }
        26 => {
            let name = new_port(Kind::Receive);
            super::ports::track(name);
            Ret::Raw(name as u64)
        }
        27 => Ret::Raw(thread_port() as u64),
        28 => Ret::Raw(TASK as u64),
        29 => Ret::Raw(HOST as u64),
        31 | 32 => {
            // mach_msg_trap(msg, option, send_size, rcv_size, rcv_name, timeout, notify)
            let opt = a[1];
            let r = msg(
                a[0],
                opt & 1 != 0,
                opt & 2 != 0,
                a[2] as u32,
                a[3] as u32,
                a[4] as u32,
                timeout_of(opt & 0x100 != 0 || opt & 0x10 != 0, a[5]),
                opt,
            );
            Ret::Raw(r as u64)
        }
        33 => kr(sema_signal(a[0] as u32, false)),
        34 => kr(sema_signal(a[0] as u32, true)),
        36 => kr(sema_wait(a[0] as u32, None)),
        37 => {
            sema_signal(a[1] as u32, false);
            kr(sema_wait(a[0] as u32, None))
        }
        38 => kr(sema_wait(a[0] as u32, Some(a[1] * 1_000_000_000 + a[2]))),
        39 => {
            sema_signal(a[1] as u32, false);
            kr(sema_wait(a[0] as u32, Some(a[2] * 1_000_000_000 + a[3])))
        }
        40 => {
            // mach_port_get_attributes(task, name, flavor, info, *count)
            let cnt = rd32(a[4]) as usize;
            let (r, info) = port_attributes(a[1] as u32, a[2] as u32, cnt);
            wr_bytes(a[3], &info);
            kr(r)
        }
        43 => {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            wr64(
                a[2],
                NEXT.fetch_add(a[1].max(1), std::sync::atomic::Ordering::Relaxed),
            );
            kr(KERN_SUCCESS)
        }
        44 | 45 => {
            // task_name_for_pid / task_for_pid: only this process exists
            if a[1] as i32 == unsafe { sys::getpid() } {
                wr32(a[2], TASK);
                kr(KERN_SUCCESS)
            } else {
                kr(KERN_FAILURE)
            }
        }
        46 => {
            wr32(a[1], unsafe { sys::getpid() } as u32);
            kr(KERN_SUCCESS)
        }
        47 => {
            if std::env::var("SABLE_BT_BOOTSTRAP").is_ok()
                && a[1] & 1 != 0
                && (a[3] as u32) == BOOTSTRAP
            {
                super::log(&format!(
                    "bootstrap request{}",
                    super::backtrace(frame.x(29), 30)
                ));
            }
            if super::TRACE_BT.load(std::sync::atomic::Ordering::Relaxed) && a[1] & 1 != 0 {
                super::log(&format!(
                    "mach_msg2 send from {}{}",
                    super::describe(frame.x(30)),
                    super::backtrace(frame.x(29), 30)
                ));
            }
            let r = msg2(a);
            if let Ret::Raw(v) = r {
                if v & 0xffff_0000 == 0x1000_0000
                    && a[1] & 1 != 0
                    && std::env::var("SABLE_BT_FAILED_SENDS").is_ok()
                {
                    super::log(&format!(
                        "send failed {v:#x}{}",
                        super::backtrace(frame.x(29), 30)
                    ));
                }
            }
            r
        }
        50 => {
            // a fresh special reply port if this thread's was destroyed
            let p = super::cur(|t| t.special_reply);
            let alive = p != 0 && with(|s| s.ports.contains_key(&p));
            let p = if !alive {
                let p = new_port(Kind::Receive);
                super::cur(|t| t.special_reply = p);
                p
            } else {
                p
            };
            Ret::Raw(p as u64)
        }
        58 => kr(0),
        59..=61 => {
            unsafe { sys::sched_yield() };
            kr(0)
        }
        62 => {
            // clock_sleep_trap(clock, sleep_type, sec, nsec, wakeup*)
            let ns = a[2] * 1_000_000_000 + a[3];
            if a[1] == 0 {
                let ts = [(ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64];
                unsafe { sys::raw(sys::nr::NANOSLEEP, [ts.as_ptr() as u64, 0, 0, 0, 0, 0]) };
            }
            kr(0)
        }
        70 => {
            // host_create_mach_voucher_trap(host, recipes, size, *voucher)
            wr32(a[3], 0);
            kr(KERN_SUCCESS)
        }
        72 => kr(KERN_NOT_SUPPORTED),
        76 => {
            // mach_port_type(task, name, *type)
            let (r, ty) = super::ports::port_type(a[1] as u32);
            if r == KERN_SUCCESS {
                wr32(a[2], ty);
            }
            kr(r)
        }
        77 => {
            // mach_port_request_notification(task, name, msgid, sync, notify, poly, *previous)
            // (a dead-name request on an untracked bridge proxy, such as a
            // daemon's service port, is the bridge's: bridge.rs)
            super::bridge::request_notification(a[1] as u32, a[2] as u32, a[3] as u32, a[4] as u32);
            // mach_port_request_notification(task, name, msgid, sync, notify, poly, *previous)
            match super::ports::request_notification(
                a[1] as u32,
                a[2] as u32,
                a[3] as u32,
                a[4] as u32,
            ) {
                Ok(prev) => {
                    if a[6] != 0 {
                        wr32(a[6], prev);
                    }
                    kr(KERN_SUCCESS)
                }
                Err(e) => kr(e),
            }
        }
        89 => {
            let (numer, denom) = super::commpage::timebase();
            wr32(a[0], numer);
            wr32(a[0] + 4, denom);
            kr(KERN_SUCCESS)
        }
        90 => {
            // mach_wait_until(deadline)
            loop {
                let now = super::commpage::abs_time();
                if now >= a[0] {
                    break;
                }
                let ns = abs_to_ns(a[0] - now);
                let ts = [(ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64];
                unsafe { sys::raw(sys::nr::NANOSLEEP, [ts.as_ptr() as u64, 0, 0, 0, 0, 0]) };
            }
            kr(KERN_SUCCESS)
        }
        91 => Ret::Raw(new_port(Kind::Timer) as u64),
        92 => {
            destroy(a[0] as u32);
            kr(KERN_SUCCESS)
        }
        93 => kr(timer_arm(a[0] as u32, a[1])),
        95 => kr(timer_arm(a[0] as u32, a[2])),
        94 => {
            with(|s| {
                if let Some(p) = s.ports.get_mut(&(a[0] as u32)) {
                    p.timer_gen += 1;
                }
            });
            if a[1] != 0 {
                wr64(a[1], 0);
            }
            kr(KERN_SUCCESS)
        }
        _ => {
            super::unimplemented("mach", -(n as i64), super::names::mach(n), frame);
            kr(KERN_FAILURE)
        }
    }
}

pub fn abs_to_ns(t: u64) -> u64 {
    let (n, d) = super::commpage::timebase();
    (t as u128 * n as u128 / d as u128) as u64
}

fn vm_protect(addr: u64, size: u64, set_max: bool, prot: i32) -> u32 {
    if size == 0 {
        return KERN_SUCCESS;
    }
    let Some(len) = size.checked_add(addr & 0xfff) else {
        return KERN_INVALID_ARGUMENT;
    };
    match mem::update_protection(addr & !0xfff, len, prot & 7, set_max) {
        Ok(()) => KERN_SUCCESS,
        Err(13) => KERN_PROTECTION_FAILURE,
        Err(_) => KERN_INVALID_ADDRESS,
    }
}

fn vm_allocate(addrp: u64, size: u64, flags: u32, mask: u64) -> u32 {
    let anywhere = flags & 1 != 0;
    let tag = flags >> 24;
    if size == 0 {
        return KERN_INVALID_ARGUMENT;
    }
    // WebKit allocates purgable buffers, writes them, then sends read-only views.
    const VM_FLAGS_PURGABLE: u32 = 2;
    let shared = flags & VM_FLAGS_PURGABLE != 0 && !super::zygote::before_app_fork();
    let size = mem::round_up(size, mem::PAGE);
    if anywhere {
        let align = if mask > 0 {
            (mask + 1).max(mem::PAGE)
        } else {
            mem::PAGE
        };
        match mem::map_anon_with_backing(None, size, 3, align, tag, shared) {
            Ok(a) => {
                wr64(addrp, a);
                KERN_SUCCESS
            }
            Err(_) => KERN_NO_SPACE,
        }
    } else {
        let at = rd64(addrp);
        if flags & 0x4000 == 0 {
            // without VM_FLAGS_OVERWRITE the range must be free
            let busy = {
                let s = mem::SPACE.lock().unwrap();
                s.next_from(at)
                    .is_some_and(|(k, r)| k < at + size && k + r.len > at)
            };
            if busy {
                return KERN_NO_SPACE;
            }
        }
        match mem::map_anon_with_backing(Some(at), size, 3, 0, tag, shared) {
            Ok(_) => KERN_SUCCESS,
            Err(_) => KERN_NO_SPACE,
        }
    }
}

/// Remove a port (a workqueue thread that never ran).
pub fn destroy_port(name: u32) {
    destroy(name);
}

fn destroy(name: u32) {
    // a proxy's send rights go back to the port's owner (bridge.rs)
    if super::ports::proxy_destroy(name) {
        return;
    }
    let gone = with(|s| {
        let gone = s.ports.contains_key(&name);
        if s.ports.get(&name).is_some_and(|p| p.tracked) {
            super::ports::destroy_receive(s, name);
        } else {
            s.ports.remove(&name);
        }
        gone
    });
    MSG_CV.notify_all();
    // destroy_receive queued tracked ports for the bridge; the rest here
    super::ports::flush_released();
    if gone {
        super::bridge::destroyed(name);
    }
}

/// Queue a message, already in the form its receiver sees, on `name`.
/// The message back when there is no such port.
pub fn enqueue(name: u32, bytes: Vec<u8>, sender: Option<Arc<[u32; 8]>>) -> Result<(), Vec<u8>> {
    let sets = with(|s| match s.ports.get_mut(&name) {
        Some(p) => {
            p.queue.push_back(QueuedMessage { bytes, sender });
            Ok(p.sets.clone())
        }
        None => Err(bytes),
    })?;
    MSG_CV.notify_all();
    super::kq::message_for(name, &sets);
    Ok(())
}

/// Change a port's kind; returns the messages it had queued (now dropped
/// from it) and takes it out of its port sets. None: no such port.
pub fn rekind(name: u32, kind: Kind) -> Option<Vec<Vec<u8>>> {
    let r = with(|s| {
        let p = s.ports.get_mut(&name)?;
        p.kind = kind;
        let q: Vec<Vec<u8>> = p.queue.drain(..).map(|m| m.bytes).collect();
        let sets = std::mem::take(&mut p.sets);
        for set in sets {
            if let Some(Kind::PortSet(m)) = s.ports.get_mut(&set).map(|p| &mut p.kind) {
                m.retain(|x| *x != name);
            }
        }
        Some(q)
    });
    MSG_CV.notify_all();
    r
}

/// A port's kind, if it exists.
pub fn kind_of(name: u32) -> Option<Kind> {
    with(|s| s.ports.get(&name).map(|p| p.kind.clone()))
}

#[derive(Clone, Copy, PartialEq)]
enum Membership {
    /// mach_port_insert_member: add to `set`, keeping other sets
    Insert,
    /// mach_port_extract_member: leave `set` only
    Extract,
    /// mach_port_move_member: leave every set, then join `set` (0: none)
    Move,
}

fn set_membership(member: u32, set: u32, op: Membership) -> u32 {
    with(|s| {
        let Some(current) = s.ports.get(&member).map(|p| p.sets.clone()) else {
            return KERN_INVALID_NAME;
        };
        if set != 0 && !matches!(s.ports.get(&set).map(|p| &p.kind), Some(Kind::PortSet(_))) {
            return KERN_INVALID_RIGHT;
        }
        let leave: Vec<u32> = match op {
            Membership::Insert if current.contains(&set) => {
                return super::ports::KERN_ALREADY_IN_SET;
            }
            Membership::Insert => vec![],
            Membership::Extract => {
                if !current.contains(&set) {
                    return KERN_NOT_IN_SET;
                }
                vec![set]
            }
            Membership::Move => current.clone(),
        };
        for old in &leave {
            if let Some(Port {
                kind: Kind::PortSet(m),
                ..
            }) = s.ports.get_mut(old)
            {
                m.retain(|x| *x != member);
            }
        }
        let mut sets: Vec<u32> = current.into_iter().filter(|x| !leave.contains(x)).collect();
        if op != Membership::Extract && set != 0 && !sets.contains(&set) {
            if let Some(Port {
                kind: Kind::PortSet(m),
                ..
            }) = s.ports.get_mut(&set)
            {
                m.push(member);
            }
            sets.push(set);
        }
        s.ports.get_mut(&member).unwrap().sets = sets;
        KERN_SUCCESS
    })
}

fn sema_of(name: u32) -> Option<Arc<Sema>> {
    with(|s| match s.ports.get(&name).map(|p| &p.kind) {
        Some(Kind::Semaphore(x)) => Some(x.clone()),
        _ => None,
    })
}

pub fn sema_signal(name: u32, all: bool) -> u32 {
    let Some(s) = sema_of(name) else {
        return KERN_INVALID_ARGUMENT;
    };
    let mut c = s.count.lock().unwrap();
    if all {
        if *c < 0 {
            *c = 0;
        }
        s.cv.notify_all();
    } else {
        *c += 1;
        s.cv.notify_one();
    }
    KERN_SUCCESS
}

/// Mach semaphore semantics: count may go negative (waiters).
pub fn sema_wait(name: u32, timeout_ns: Option<u64>) -> u32 {
    let Some(s) = sema_of(name) else {
        return KERN_INVALID_ARGUMENT;
    };
    let mut c = s.count.lock().unwrap();
    let deadline =
        timeout_ns.map(|t| std::time::Instant::now() + std::time::Duration::from_nanos(t));
    while *c <= 0 {
        if super::signal::interrupted() {
            return KERN_ABORTED; // libdispatch waits again
        }
        match deadline {
            None => {
                c =
                    s.cv.wait_timeout(c, std::time::Duration::from_millis(100))
                        .unwrap()
                        .0
            }
            Some(d) => {
                let now = std::time::Instant::now();
                if now >= d {
                    return KERN_OPERATION_TIMED_OUT;
                }
                c = s.cv.wait_timeout(c, d - now).unwrap().0;
            }
        }
    }
    *c -= 1;
    KERN_SUCCESS
}

/// Armed mk_timers by (deadline, tiebreak) -> (port, generation).
static TIMERS: Mutex<std::collections::BTreeMap<(u64, u64), (u32, u64)>> =
    Mutex::new(std::collections::BTreeMap::new());
static TIMER_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static TIMER_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Fire due mk_timers: queue the expiry message on the port if the timer was
/// not re-armed or cancelled since (its generation still matches). Called by
/// the kqueue service thread, which serves timers too (one host thread per
/// phone, not one each); returns the time until the next deadline.
pub fn fire_timers() -> Option<std::time::Duration> {
    let mut fired = false;
    let next = loop {
        let mut t = TIMERS.lock().unwrap();
        let Some((&(deadline, seq), &(name, tgen))) = t.iter().next() else {
            break None;
        };
        let now = super::commpage::abs_time();
        if now < deadline {
            break Some(std::time::Duration::from_nanos(abs_to_ns(deadline - now)));
        }
        t.remove(&(deadline, seq));
        drop(t);
        fired |= with(|s| match s.ports.get_mut(&name) {
            // XNU sends an mk_timer's expiry from one preallocated message
            // (queue limit 1): while it is still queued, a later expiry adds
            // nothing.
            Some(p) if p.timer_gen == tgen => {
                if p.queue.is_empty() {
                    let mut m = vec![0u8; 48];
                    m[4..8].copy_from_slice(&48u32.to_le_bytes());
                    m[12..16].copy_from_slice(&name.to_le_bytes());
                    p.queue.push_back(m.into());
                }
                true
            }
            _ => false,
        });
    };
    if fired {
        MSG_CV.notify_all();
    }
    next
}

fn timer_arm(name: u32, deadline: u64) -> u32 {
    let tgen = with(|s| match s.ports.get_mut(&name) {
        Some(p) => {
            p.timer_gen += 1;
            Some(p.timer_gen)
        }
        None => None,
    });
    let Some(tgen) = tgen else {
        return KERN_INVALID_ARGUMENT;
    };
    let mut t = TIMERS.lock().unwrap();
    let pid = unsafe { sys::getpid() };
    if TIMER_PID.swap(pid, std::sync::atomic::Ordering::Relaxed) != pid {
        // first timer in this process (or the first since fork)
        t.clear();
    }
    let seq = TIMER_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    t.insert((deadline, seq), (name, tgen));
    drop(t);
    let now = super::commpage::abs_time();
    super::kq::timers_changed_due(std::time::Duration::from_nanos(abs_to_ns(
        deadline.saturating_sub(now),
    )));
    KERN_SUCCESS
}

fn timeout_of(has: bool, ms: u64) -> Option<u64> {
    if has { Some(ms * 1_000_000) } else { None }
}

/// Port dispositions after transfer: MOVE_RECEIVE -> PORT_RECEIVE (16),
/// MOVE_SEND/COPY_SEND/MAKE_SEND -> PORT_SEND (17), MOVE/MAKE_SEND_ONCE -> PORT_SEND_ONCE (18).
/// mach_port_get_attributes: (kr, `cnt` info words).
fn port_attributes(name: u32, flavor: u32, cnt: usize) -> (u32, Vec<u8>) {
    let mut info = vec![0u8; cnt * 4];
    let put = |info: &mut Vec<u8>, words: &[u32]| {
        for (i, w) in words.iter().enumerate().take(cnt) {
            info[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
    };
    match flavor {
        1 => {
            // MACH_PORT_LIMITS_INFO: qlimit
            let st = super::ports::receive_status(name);
            put(&mut info, &[st.map_or(5, |s| s[3])]);
        }
        2 => match super::ports::receive_status(name) {
            // MACH_PORT_RECEIVE_STATUS
            Some(st) => put(&mut info, &st),
            None => return (KERN_INVALID_RIGHT, info),
        },
        _ => {}
    }
    (KERN_SUCCESS, info)
}

pub fn received_disposition_pub(d: u32) -> u32 {
    received_disposition(d)
}

fn received_disposition(d: u32) -> u32 {
    match d {
        16 => 16,
        17 | 19 | 20 => 17,
        18 | 21 => 18,
        x => x,
    }
}

fn msg2(a: &[u64; 8]) -> Ret {
    // mach_msg2_trap(data, options, bits|send_size<<32, remote|local<<32, voucher|id<<32,
    //                desc_count|rcv_name<<32, rcv_size|priority<<32, timeout)
    let opts = a[1];
    let send = opts & 1 != 0;
    let rcv = opts & 2 != 0;
    let rcv_name = (a[5] >> 32) as u32;
    let timeout = if opts & 0x100 != 0 || opts & 0x10 != 0 {
        Some(a[7] * 1_000_000)
    } else {
        None
    };
    // MACH64_MSG_VECTOR: data is [message vector, aux vector]; the size fields carry vector counts
    let (msg_addr, rcv_addr, send_size, rcv_size, aux) = if opts & (1 << 32) != 0 {
        let v = a[0];
        let count = ((a[2] >> 32) as u32).max(a[6] as u32);
        let aux = (count >= 2).then(|| (rd64(v + 24), rd64(v + 32), rd32(v + 44)));
        let rcv_at = if rd64(v + 8) != 0 {
            rd64(v + 8)
        } else {
            rd64(v)
        };
        (rd64(v), rcv_at, rd32(v + 16), rd32(v + 20), aux)
    } else {
        (a[0], a[0], (a[2] >> 32) as u32, a[6] as u32, None)
    };
    if send {
        // the kernel takes the header from the arguments
        wr32(msg_addr, a[2] as u32);
        wr32(msg_addr + 4, send_size);
        wr32(msg_addr + 8, a[3] as u32);
        wr32(msg_addr + 12, (a[3] >> 32) as u32);
        wr32(msg_addr + 16, a[4] as u32);
        wr32(msg_addr + 20, (a[4] >> 32) as u32);
        let r = msg(msg_addr, true, false, send_size, 0, 0, None, opts);
        if r != 0 {
            return Ret::Raw(r as u64);
        }
    }
    if rcv {
        let r = msg(rcv_addr, false, true, 0, rcv_size, rcv_name, timeout, opts);
        if let Some((_, aux_rcv, aux_rcv_size)) = aux {
            // no auxiliary data is ever attached: report an empty aux header
            if aux_rcv != 0 && aux_rcv_size >= 8 {
                wr32(aux_rcv, 0);
            }
        }
        return Ret::Raw(r as u64);
    }
    Ret::Raw(0)
}

/// Send and/or receive. `buf` holds the message on send and receives into it.
#[allow(clippy::too_many_arguments)]
pub fn msg(
    buf: u64,
    send: bool,
    rcv: bool,
    send_size: u32,
    rcv_size: u32,
    rcv_name: u32,
    timeout_ns: Option<u64>,
    opts: u64,
) -> u32 {
    if send {
        // an explicit queue limit: wait for room, or MACH_SEND_TIMEOUT
        let dest = rd32(buf + 8);
        if super::ports::queue_full(dest) {
            let deadline = (opts & 0x10 != 0).then(|| {
                std::time::Instant::now() + std::time::Duration::from_nanos(timeout_ns.unwrap_or(0))
            });
            let mut g = SPACE.lock().unwrap();
            loop {
                drop(g);
                if !super::ports::queue_full(dest) {
                    break;
                }
                if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                    return MACH_SEND_TIMED_OUT;
                }
                g = SPACE.lock().unwrap();
                g = MSG_CV
                    .wait_timeout(g, std::time::Duration::from_millis(20))
                    .unwrap()
                    .0;
            }
        }
        let m = super::rd_bytes(buf, send_size as usize).to_vec();
        let (remote, local, id) = (rd32(buf + 8), rd32(buf + 12), rd32(buf + 20));
        let head: Vec<u8> = m.iter().take(64).copied().collect();
        let r = send_msg(m);
        crate::trace!(
            "mach_msg send to {remote:#x} reply {local:#x} id {id} size {send_size} = {r:#x} bytes {head:02x?}"
        );
        if r != 0 {
            return r;
        }
    }
    if rcv {
        let r = receive(buf, rcv_size, rcv_name, timeout_ns, opts);
        crate::trace!(
            "mach_msg receive on {rcv_name:#x} = {r:#x} id {} from {:#x} bytes {:02x?}",
            rd32(buf + 20),
            rd32(buf + 8),
            if r == 0 {
                super::rd_bytes(buf, (rd32(buf + 4) as usize).min(64))
            } else {
                &[]
            }
        );
        return r;
    }
    0
}

fn send_msg(mut m: Vec<u8>) -> u32 {
    if m.len() < 24 {
        return 0x1000_0002; // MACH_SEND_MSG_TOO_SMALL
    }
    let bits = u32::from_le_bytes(m[0..4].try_into().unwrap());
    let remote = u32::from_le_bytes(m[8..12].try_into().unwrap());
    let local = u32::from_le_bytes(m[12..16].try_into().unwrap());
    let id = u32::from_le_bytes(m[20..24].try_into().unwrap());
    // a send-once name delivers to its port and is consumed
    let remote = with(|s| super::ports::take_send_once(s, remote)).unwrap_or(remote);
    let kind = with(|s| s.ports.get(&remote).map(|p| p.kind.clone()));
    let Some(kind) = kind else {
        crate::trace!("mach_msg: send to dead/unknown port {remote:#x} id {id}");
        return MACH_SEND_INVALID_DEST;
    };
    match kind {
        Kind::Receive | Kind::Timer => {
            // swap ports as the receiver sees them
            let rbits = bits & 0x1f;
            let lbits = (bits >> 8) & 0x1f;
            let nbits =
                (bits & !0x1f1f) | received_disposition(lbits) | (received_disposition(rbits) << 8);
            m[0..4].copy_from_slice(&nbits.to_le_bytes());
            m[8..12].copy_from_slice(&local.to_le_bytes());
            m[12..16].copy_from_slice(&remote.to_le_bytes());
            let carried = super::ports::send_rights_sent(&m, lbits);
            fix_descriptors(&mut m);
            let sets = with(|s| {
                for (name, disp) in carried {
                    super::ports::send_right_out(s, name, disp);
                }
                let p = s.ports.get_mut(&remote).unwrap();
                p.queue.push_back(m.into());
                p.sets.clone()
            });
            MSG_CV.notify_all();
            super::kq::message_for(remote, &sets);
            0
        }
        Kind::PortSet(_) | Kind::DeadName => MACH_SEND_INVALID_DEST,
        Kind::Remote { conn, peer, moved } => super::bridge::forward(conn, peer, moved, remote, &m),
        Kind::Sink(name) => {
            // XPC check-in: receive rights the client moves to "the server" become our peers
            if bits & 0x8000_0000 != 0 && m.len() >= 28 {
                let count = u32::from_le_bytes(m[24..28].try_into().unwrap()) as usize;
                for k in 0..count {
                    let o = 28 + k * 12;
                    if o + 12 <= m.len() && m[o + 11] == 0 && m[o + 10] == 16 {
                        let port = u32::from_le_bytes(m[o..o + 4].try_into().unwrap());
                        with(|s| {
                            if let Some(p) = s.ports.get_mut(&port) {
                                p.kind = Kind::SinkPeer(name.clone());
                            }
                        });
                    }
                }
            }
            crate::trace!("sink {name}: accepted message id {id:#x}");
            0
        }
        Kind::SinkPeer(name) => {
            crate::trace!("sink peer {name}: request id {id:#x}, reply port {local:#x}");
            // only XPC messages-with-reply (id 0x40000000) are requests
            if local != 0 && id == 0x4000_0000 {
                let mut r = vec![0u8; 24];
                r[0..4].copy_from_slice(&18u32.to_le_bytes()); // PORT_SEND_ONCE as the receiver sees it
                r[12..16].copy_from_slice(&local.to_le_bytes());
                r[20..24].copy_from_slice(&0x2000_0000u32.to_le_bytes());
                r.extend(super::launchd::encode(&super::launchd::Val::Dict(vec![])));
                let len = r.len() as u32;
                r[4..8].copy_from_slice(&len.to_le_bytes());
                let sets = with(|s| {
                    s.ports.get_mut(&local).map_or(vec![], |p| {
                        p.queue.push_back(r.into());
                        p.sets.clone()
                    })
                });
                MSG_CV.notify_all();
                super::kq::message_for(local, &sets);
            }
            0
        }
        Kind::Bootstrap => {
            if let Some(r) = super::launchd::handle(&m) {
                if local != 0 {
                    let mut r = r;
                    let complex = u32::from_le_bytes(r[0..4].try_into().unwrap()) & 0x8000_0000;
                    r[0..4].copy_from_slice(&(18u32 | complex).to_le_bytes());
                    let len = r.len() as u32;
                    r[4..8].copy_from_slice(&len.to_le_bytes());
                    r[8..12].copy_from_slice(&0u32.to_le_bytes());
                    r[12..16].copy_from_slice(&local.to_le_bytes());
                    let sets = with(|s| {
                        s.ports.get_mut(&local).map_or(vec![], |p| {
                            p.queue.push_back(r.into());
                            p.sets.clone()
                        })
                    });
                    MSG_CV.notify_all();
                    super::kq::message_for(local, &sets);
                }
            }
            0
        }
        _ => {
            // a kernel object: run the MIG routine and queue the reply
            let reply = mig(&kind, &m, id, remote);
            if let Some(mut r) = reply {
                if local != 0 {
                    // reply header: remote = reply port, local = 0, bits = MOVE_SEND_ONCE as seen by the receiver
                    let complex = u32::from_le_bytes(r[0..4].try_into().unwrap()) & 0x8000_0000;
                    r[0..4].copy_from_slice(&(18u32 | complex).to_le_bytes());
                    let len = r.len() as u32;
                    r[4..8].copy_from_slice(&len.to_le_bytes());
                    r[8..12].copy_from_slice(&0u32.to_le_bytes());
                    r[12..16].copy_from_slice(&local.to_le_bytes());
                    r[16..20].copy_from_slice(&0u32.to_le_bytes());
                    r[20..24].copy_from_slice(&(id + 100).to_le_bytes());
                    let sets = with(|s| match s.ports.get_mut(&local) {
                        Some(p) => {
                            p.queue.push_back(r.into());
                            Some(p.sets.clone())
                        }
                        None => {
                            super::ports::discard_message(s, &r);
                            None
                        }
                    });
                    match &sets {
                        Some(sets) => super::kq::message_for(local, sets),
                        None => crate::trace!("mig reply port {local:#x} gone"),
                    }
                    MSG_CV.notify_all();
                } else {
                    super::ports::drop_message(&r);
                }
            }
            0
        }
    }
}

fn fix_descriptors(m: &mut [u8]) {
    let bits = u32::from_le_bytes(m[0..4].try_into().unwrap());
    if bits & 0x8000_0000 == 0 || m.len() < 28 {
        return;
    }
    let count = u32::from_le_bytes(m[24..28].try_into().unwrap()) as usize;
    let mut o = 28;
    for _ in 0..count {
        if o + 12 > m.len() {
            break;
        }
        let ty = m[o + 11];
        match ty {
            0 => {
                // port descriptor: name, pad, pad2(u16), disposition(u8), type(u8)
                m[o + 10] = received_disposition(m[o + 10] as u32) as u8;
                o += 12;
            }
            1 | 3 => {
                // OOL / OOL volatile (64-bit): address, deallocate/copy/pad, type, size
                let addr = u64::from_le_bytes(m[o..o + 8].try_into().unwrap());
                let size = u32::from_le_bytes(m[o + 12..o + 16].try_into().unwrap()) as u64;
                let dealloc = m[o + 8] != 0;
                // copy into fresh memory for the receiver
                if size > 0 {
                    OOL_COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    OOL_BYTES.fetch_add(size, std::sync::atomic::Ordering::Relaxed);
                    if let Ok(na) = mem::map_anon(None, size, 3, mem::PAGE, super::kstats::TAG_OOL)
                    {
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                addr as *const u8,
                                na as *mut u8,
                                size as usize,
                            )
                        };
                        m[o..o + 8].copy_from_slice(&na.to_le_bytes());
                        if dealloc {
                            let _ = mem::unmap(
                                addr & !0xfff,
                                mem::round_up(size + (addr & 0xfff), 0x1000),
                            );
                        }
                    }
                }
                o += 16;
            }
            2 => {
                // OOL ports: address, deallocate, copy, disposition, type, count
                o += 16;
            }
            _ => break,
        }
    }
}

/// For kqueue: the first port (of `name`, or of its set) with a queued message, and that message's size.
pub fn queued(name: u32) -> Option<(u32, usize)> {
    with(|s| {
        let members = match s.ports.get(&name).map(|p| &p.kind) {
            Some(Kind::PortSet(m)) => m.clone(),
            Some(_) => vec![name],
            None => return None,
        };
        members.into_iter().find_map(|m| {
            s.ports
                .get(&m)
                .and_then(|p| p.queue.front().map(|q| (m, q.bytes.len())))
        })
    })
}

fn find_message(s: &mut Space, name: u32) -> Result<Option<(u32, QueuedMessage)>, u32> {
    let members = match s.ports.get(&name).map(|p| &p.kind) {
        None | Some(Kind::DeadName) | Some(Kind::SendOnce(_)) => return Err(MACH_RCV_INVALID_NAME),
        Some(Kind::PortSet(m)) => m.clone(),
        Some(_) => vec![name],
    };
    for m in members {
        if let Some(p) = s.ports.get_mut(&m) {
            if let Some(msg) = p.queue.pop_front() {
                p.seqno += 1;
                return Ok(Some((m, msg)));
            }
        }
    }
    Ok(None)
}

fn receive(buf: u64, rcv_size: u32, name: u32, timeout_ns: Option<u64>, opts: u64) -> u32 {
    let deadline =
        timeout_ns.map(|t| std::time::Instant::now() + std::time::Duration::from_nanos(t));
    let mut g = SPACE.lock().unwrap();
    loop {
        let s = g.as_mut().unwrap();
        match find_message(s, name) {
            Err(e) => return e,
            Ok(Some((port, message))) => {
                let m = &message.bytes;
                let elements = ((opts >> 24) & 0xf) as usize;
                let tsize = [8usize, 12, 20, 52, 60, 68, 68, 68][elements.min(7)];
                if m.len() + tsize > rcv_size as usize {
                    if opts & 4 != 0 {
                        // MACH_RCV_LARGE: leave it queued, report the size
                        let need = (m.len() + tsize) as u32;
                        s.ports.get_mut(&port).unwrap().queue.push_front(message);
                        wr32(buf + 4, need);
                        return MACH_RCV_TOO_LARGE;
                    }
                    super::ports::discard_message(s, m);
                    return MACH_RCV_TOO_LARGE;
                }
                for name in super::ports::carried_send_rights(m) {
                    super::ports::send_right_in(s, name);
                }
                if s.ports.get(&port).is_some_and(|p| p.qlimit > 0) {
                    MSG_CV.notify_all(); // a sender may be waiting for room
                }
                wr_bytes(buf, m);
                let mut trailer = vec![0u8; tsize];
                trailer[4..8].copy_from_slice(&(tsize as u32).to_le_bytes());
                if tsize >= 52 {
                    for (i, v) in message
                        .sender
                        .as_deref()
                        .copied()
                        .unwrap_or_else(audit_token)
                        .iter()
                        .enumerate()
                    {
                        trailer[20 + i * 4..24 + i * 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
                if tsize >= 60 {
                    // MACH_RCV_TRAILER_CTX: the receiving port's context.
                    // libdispatch on iOS 26 finds an async reply's bookkeeping
                    // there (the guard it set on the reply port).
                    let ctx = s.ports.get(&port).map_or(0, |p| p.context);
                    trailer[52..60].copy_from_slice(&ctx.to_le_bytes());
                }
                wr_bytes(buf + m.len() as u64, &trailer);
                return 0;
            }
            Ok(None) => {}
        }
        if super::signal::interrupted() {
            return MACH_RCV_INTERRUPTED;
        }
        match deadline {
            None => {
                g = MSG_CV
                    .wait_timeout(g, std::time::Duration::from_millis(100))
                    .unwrap()
                    .0
            }
            Some(d) => {
                let now = std::time::Instant::now();
                if now >= d {
                    return MACH_RCV_TIMED_OUT;
                }
                g = MSG_CV
                    .wait_timeout(g, (d - now).min(std::time::Duration::from_millis(100)))
                    .unwrap()
                    .0;
            }
        }
    }
}

// ---- MIG ----

pub fn mig_name(id: u32) -> &'static str {
    super::names::mig(id)
}

const NDR: [u8; 8] = [0, 0, 0, 0, 1, 0, 0, 0];

fn reply_simple(ret: u32) -> Vec<u8> {
    let mut r = vec![0u8; 24];
    r.extend(NDR);
    r.extend(ret.to_le_bytes());
    r
}

fn reply_with(ret: u32, body: &[u8]) -> Vec<u8> {
    let mut r = reply_simple(ret);
    r.extend(body);
    r
}

fn reply_port(port: u32, disposition: u8) -> Vec<u8> {
    let mut r = vec![0u8; 24];
    r[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    r.extend(1u32.to_le_bytes()); // descriptor count
    r.extend(port.to_le_bytes());
    r.extend([0u8; 4]);
    r.extend([0u8, 0]);
    r.push(disposition);
    r.push(0); // MACH_MSG_PORT_DESCRIPTOR
    r
}

fn u32_at(m: &[u8], o: usize) -> u32 {
    m.get(o..o + 4)
        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn u64_at(m: &[u8], o: usize) -> u64 {
    m.get(o..o + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
}

fn mig(_kind: &Kind, m: &[u8], id: u32, _dest: u32) -> Option<Vec<u8>> {
    if matches!(_kind, Kind::MemoryEntry) {
        return Some(reply_simple(MIG_BAD_ID as u32));
    }
    if let Kind::Service(name) = _kind {
        super::note("service-mig", id as i64, true);
        return match super::services::mig(name, id, m) {
            Some(body) => {
                let mut r = vec![0u8; 24];
                r.extend(body);
                Some(r)
            }
            None => {
                super::log(&format!("service {name}: unimplemented MIG routine {id}"));
                super::note("service-mig", id as i64, false);
                Some(reply_simple(MIG_BAD_ID as u32))
            }
        };
    }
    super::note("mig", id as i64, true);
    crate::trace!("mig {id} ({})", mig_name(id));
    // body after header (24) + NDR (8) for simple requests
    let b = 32;
    Some(match id {
        3418 => {
            // semaphore_create(task, policy, value)
            let value = u32_at(m, b + 4) as i32;
            let name = new_port(Kind::Semaphore(Arc::new(Sema {
                count: Mutex::new(value as i64),
                cv: Condvar::new(),
            })));
            reply_port(name, 17)
        }
        3419 => {
            // semaphore_destroy(task, semaphore port descriptor)
            let name = u32_at(m, 28);
            destroy(name);
            reply_simple(0)
        }
        3409 => {
            // task_get_special_port(task, which): TASK_BOOTSTRAP_PORT (4) is Sable's launchd
            match u32_at(m, b) {
                4 => reply_port(BOOTSTRAP, 17),
                _ => reply_port(0, 17),
            }
        }
        3206 => reply_simple(super::ports::deallocate(u32_at(m, b))),
        3208 => reply_simple(super::ports::mod_refs(
            u32_at(m, b),
            u32_at(m, b + 4),
            u32_at(m, b + 8) as i32,
        )),
        3205 => {
            // mach_port_destroy(task, name): every right the name holds
            let name = u32_at(m, b);
            let _ = super::ports::mod_refs(name, super::ports::MACH_PORT_RIGHT_RECEIVE, -1);
            destroy(name);
            reply_simple(0)
        }
        3207 => {
            // mach_port_get_refs(task, name, right) -> refs
            let (r, n) = super::ports::get_refs(u32_at(m, b), u32_at(m, b + 4));
            if r == 0 {
                reply_with(0, &n.to_le_bytes())
            } else {
                reply_simple(r)
            }
        }
        3201 => {
            // mach_port_type(task, name) -> type
            let (r, t) = super::ports::port_type(u32_at(m, b));
            if r == 0 {
                reply_with(0, &t.to_le_bytes())
            } else {
                reply_simple(r)
            }
        }
        3211 => {
            // mach_port_get_set_status(task, name) -> members (OOL), count
            match super::ports::set_members(u32_at(m, b)) {
                Ok(members) => {
                    let bytes: Vec<u8> = members.iter().flat_map(|p| p.to_le_bytes()).collect();
                    let addr = mem::map_anon(
                        None,
                        bytes.len().max(4) as u64,
                        3,
                        mem::PAGE,
                        super::kstats::TAG_REPLY,
                    )
                    .unwrap_or(0);
                    wr_bytes(addr, &bytes);
                    let mut r = vec![0u8; 24];
                    r[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
                    r.extend(1u32.to_le_bytes());
                    r.extend(addr.to_le_bytes());
                    r.extend([0u8, 0, 0, 1]); // deallocate, copy, pad, MACH_MSG_OOL_DESCRIPTOR
                    r.extend((bytes.len() as u32).to_le_bytes());
                    r.extend(NDR);
                    r.extend((members.len() as u32).to_le_bytes());
                    r
                }
                Err(e) => reply_simple(e),
            }
        }
        3218 => {
            // mach_port_set_attributes(task, name, flavor, count, info[count])
            let (name, flavor) = (u32_at(m, b), u32_at(m, b + 4));
            if flavor == 1 {
                reply_simple(super::ports::set_qlimit(name, u32_at(m, b + 12)))
            } else {
                reply_simple(0)
            }
        }
        3410 | 3413 | 3420 | 3440 | 3613 | 3617 | 8000 | 8001 | 3213 | 3229 | 3214 | 3444
        | 3445 | 3447 | 3448 | 3611 | 3626 | 3216 | 3210 => {
            if id == 3213 {
                // previous notify port: none
                reply_port(0, 18)
            } else {
                reply_simple(0)
            }
        }
        201 => {
            // host_kernel_version -> kernel_version_t (inline string, 512 max)
            let v = b"Darwin Kernel Version 25.2.0: Sable; root:xnu/RELEASE_ARM64\0";
            let mut body = 0u32.to_le_bytes().to_vec(); // offset
            body.extend((v.len() as u32).to_le_bytes());
            body.extend(v);
            while !body.len().is_multiple_of(4) {
                body.push(0);
            }
            reply_with(0, &body)
        }
        206 => reply_port(new_port(Kind::Clock), 17),
        1000 => {
            // clock_get_time -> mach_timespec_t (u32 sec, i32 nsec)
            let ns = sys::now_ns(1);
            let mut body = ((ns / 1_000_000_000) as u32).to_le_bytes().to_vec();
            body.extend(((ns % 1_000_000_000) as u32).to_le_bytes());
            reply_with(0, &body)
        }
        3204 => {
            // mach_port_allocate(task, right) -> name
            let right = u32_at(m, b);
            let kind = if right == 3 {
                Kind::PortSet(vec![])
            } else {
                Kind::Receive
            };
            reply_with(0, &new_port(kind).to_le_bytes())
        }
        3215 => {
            // mach_port_extract_right(task, name, msgt_name) -> the right, moved
            // to the caller: within one task the same name, with the
            // disposition the caller asked for as the receiver sees it
            let (name, msgt) = (u32_at(m, b), u32_at(m, b + 4));
            match super::ports::extract_right(name, msgt) {
                Ok((n, disp)) => {
                    let mut r = reply_port(n, disp as u8);
                    r.extend(NDR);
                    r.extend(disp.to_le_bytes());
                    r
                }
                Err(e) => reply_simple(e),
            }
        }
        3226 => {
            let (member, set) = (u32_at(m, b), u32_at(m, b + 4));
            reply_simple(set_membership(member, set, Membership::Insert))
        }
        3227 => {
            let (member, set) = (u32_at(m, b), u32_at(m, b + 4));
            reply_simple(set_membership(member, set, Membership::Extract))
        }
        3228 => {
            let name = u32_at(m, b);
            let ctx = with(|s| s.ports.get(&name).map_or(0, |p| p.context));
            reply_with(0, &ctx.to_le_bytes())
        }
        3217 => {
            // mach_port_get_attributes(task, name, flavor, count) -> info[count], count
            let cnt = u32_at(m, b + 8) as usize;
            let (r, info) = port_attributes(u32_at(m, b), u32_at(m, b + 4), cnt);
            let mut body = (cnt as u32).to_le_bytes().to_vec();
            body.extend(info);
            reply_with(r, &body)
        }
        3405 => {
            let flavor = u32_at(m, b);
            let cnt = (u32_at(m, b + 4) as usize).min(256);
            let mut info = vec![0u8; cnt * 4];
            let (r, n) = task_info_bytes(flavor, &mut info);
            let mut body = (n as u32).to_le_bytes().to_vec();
            body.extend(&info[..n * 4]);
            reply_with(r, &body)
        }
        3612 => {
            let flavor = u32_at(m, b);
            let cnt = (u32_at(m, b + 4) as usize).min(256);
            let mut info = vec![0u8; cnt * 4];
            let (r, n) = thread_info_bytes(flavor, &mut info);
            let mut body = (n as u32).to_le_bytes().to_vec();
            body.extend(&info[..n * 4]);
            reply_with(r, &body)
        }
        3618 | 3421 => {
            // thread_policy_get / task_policy_get(thread, flavor, count, get_default) -> info, count, get_default
            let cnt = (u32_at(m, b + 4) as usize).min(256);
            let mut body = (cnt as u32).to_le_bytes().to_vec();
            body.extend(vec![0u8; cnt * 4]);
            body.extend(1u32.to_le_bytes());
            reply_with(0, &body)
        }
        3414 => {
            // task_get_exception_ports: count 0 (no ports descriptors)
            let mut r = vec![0u8; 24];
            r[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
            r.extend(0u32.to_le_bytes());
            r.extend(NDR);
            r.extend(0u32.to_le_bytes());
            r
        }
        200 => {
            // host_info(host, flavor, count)
            let flavor = u32_at(m, b);
            let cnt = (u32_at(m, b + 4) as usize).min(256);
            let mut info = vec![0u8; cnt * 4];
            let n = host_info_bytes(flavor, &mut info);
            let mut body = (n as u32).to_le_bytes().to_vec();
            body.extend(&info[..n * 4]);
            reply_with(if n == 0 { KERN_INVALID_ARGUMENT } else { 0 }, &body)
        }
        216 | 219 => {
            // host_statistics / host_statistics64: counters Sable does not keep, zero
            let cnt = (u32_at(m, b + 4) as usize).min(256);
            let mut body = (cnt as u32).to_le_bytes().to_vec();
            body.extend(vec![0u8; cnt * 4]);
            reply_with(0, &body)
        }
        202 => reply_with(0, &0x4000u64.to_le_bytes()),
        205 => {
            // host_get_io_main: an IOKit main port whose requests fail (no IOKit registry)
            reply_port(new_port(Kind::Service("IOKit".into())), 17)
        }
        4813 => vm_remap(m),
        4807 => {
            // mach_vm_copy(target, source_address, size, dest_address)
            let (src, size, dst) = (u64_at(m, b), u64_at(m, b + 8), u64_at(m, b + 16));
            unsafe { std::ptr::copy(src as *const u8, dst as *mut u8, size as usize) };
            reply_simple(0)
        }
        3402 => {
            // task_threads -> OOL array of thread ports (every guest thread)
            let ports: Vec<u32> = with(|s| {
                let mut v: Vec<u32> = s
                    .ports
                    .iter()
                    .filter_map(|(n, p)| matches!(p.kind, Kind::Thread(t) if t != 0).then_some(*n))
                    .collect();
                v.sort();
                v
            });
            let bytes: Vec<u8> = ports.iter().flat_map(|p| p.to_le_bytes()).collect();
            let addr = mem::map_anon(
                None,
                bytes.len().max(4) as u64,
                3,
                mem::PAGE,
                super::kstats::TAG_REPLY,
            )
            .unwrap_or(0);
            wr_bytes(addr, &bytes);
            let mut r = vec![0u8; 24];
            r[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
            r.extend(1u32.to_le_bytes());
            r.extend(addr.to_le_bytes());
            r.extend([0u8, 0, 17, 2]); // deallocate, copy, disposition PORT_SEND, MACH_MSG_OOL_PORTS_DESCRIPTOR
            r.extend((ports.len() as u32).to_le_bytes());
            r.extend(NDR);
            r.extend((ports.len() as u32).to_le_bytes());
            r
        }
        3603 => {
            // thread_get_state(thread, flavor, count) -> state (ARM_THREAD_STATE64 only)
            let (flavor, cnt) = (u32_at(m, b), u32_at(m, b + 4) as usize);
            let tid = with(|s| match s.ports.get(&_dest).map(|p| &p.kind) {
                Some(Kind::Thread(t)) => Some(*t),
                _ => None,
            });
            match (flavor, tid.and_then(super::thread::sample_pc)) {
                (6, Some((pc, sp, fp, lr))) if cnt >= 68 => {
                    let mut st = vec![0u8; 68 * 4];
                    st[232..240].copy_from_slice(&fp.to_le_bytes());
                    st[240..248].copy_from_slice(&lr.to_le_bytes());
                    st[248..256].copy_from_slice(&sp.to_le_bytes());
                    st[256..264].copy_from_slice(&pc.to_le_bytes());
                    let mut body = 68u32.to_le_bytes().to_vec();
                    body.extend(st);
                    reply_with(0, &body)
                }
                _ => reply_with(KERN_FAILURE, &0u32.to_le_bytes()),
            }
        }
        412 => {
            // host_get_special_port(host, node, which): HOST_PORT is the host port;
            // privileged ports are not available (KERN_INVALID_ARGUMENT, as for an unprivileged task)
            match u32_at(m, b + 4) {
                1 => reply_port(HOST, 17),
                _ => reply_simple(KERN_INVALID_ARGUMENT),
            }
        }
        3816 | 3825 | 4817 if matches!(_kind, Kind::Task) => {
            if m.len() != 68 || u32_at(m, 24) != 1 || m[39] != 0 || u32_at(m, 28) != 0 {
                return Some(reply_simple(KERN_INVALID_ARGUMENT));
            }
            match mem::MemoryEntry::create(u64_at(m, 56), u64_at(m, 48), u32_at(m, 64)) {
                Ok(entry) => {
                    let size = entry.size();
                    let name = with(|s| {
                        let n = s.alloc(Kind::MemoryEntry);
                        let p = s.ports.get_mut(&n).unwrap();
                        p.entry = Some(entry);
                        p.tracked = true;
                        p.transit = 1; // the send right in this MIG reply
                        n
                    });
                    let mut r = reply_port(name, 17);
                    r.extend(NDR);
                    r.extend(size.to_le_bytes());
                    r
                }
                Err(kr) => reply_simple(kr),
            }
        }
        3803 | 4802 if matches!(_kind, Kind::Task) => reply_simple(vm_protect(
            u64_at(m, b),
            u64_at(m, b + 8),
            u32_at(m, b + 16) != 0,
            u32_at(m, b + 20) as i32,
        )),
        4810 => reply_simple(0),
        4801 => {
            let (addr, size) = (u64_at(m, b), u64_at(m, b + 8));
            if size > 0 {
                let _ = mem::unmap(addr & !0xfff, mem::round_up(size + (addr & 0xfff), 0x1000));
            }
            reply_simple(0)
        }
        4800 => {
            let mut addr = u64_at(m, b);
            let (size, flags) = (u64_at(m, b + 8), u32_at(m, b + 16));
            let r = vm_allocate(&mut addr as *mut u64 as u64, size, flags, 0);
            reply_with(r, &addr.to_le_bytes())
        }
        3812 | 3826 | 4811 if matches!(_kind, Kind::Task) => {
            // mach_vm_map(target, address, size, mask, flags, object(port desc), offset, copy, cur, max, inherit)
            // complex request: header 24 + body count 4 + port desc 12 + NDR 8 + address...
            let o = 24 + 4 + 12 + 8;
            let mut addr = u64_at(m, o);
            let (size, mask, flags) = (u64_at(m, o + 8), u64_at(m, o + 16), u32_at(m, o + 24));
            let object = u32_at(m, 28);
            crate::trace!(
                "mach_vm_map size {size:#x} flags {flags:#x} inherit {}",
                u32_at(m, o + 48)
            );
            if object != 0 {
                if m.len() != 100 || u32_at(m, 24) != 1 || m[39] != 0 {
                    return Some(reply_simple(KERN_INVALID_ARGUMENT));
                }
                let entry = with(|s| {
                    s.ports
                        .get(&object)
                        .filter(|p| p.srefs > 0)
                        .and_then(|p| p.entry.clone())
                });
                const RETURN_DATA_ADDR: u32 = 0x10_0000;
                match entry {
                    None => reply_simple(KERN_INVALID_RIGHT),
                    Some(_) if (flags & 0x00ff_ffff) & !RETURN_DATA_ADDR != 1 => {
                        reply_simple(KERN_NOT_SUPPORTED)
                    }
                    Some(e) => match e.map(
                        u64_at(m, 76),
                        size,
                        mask,
                        u32_at(m, 84) != 0,
                        u32_at(m, 88),
                        u32_at(m, 92),
                    ) {
                        Ok(base) => {
                            let offset = if flags & RETURN_DATA_ADDR != 0 {
                                e.data_offset()
                            } else {
                                0
                            };
                            reply_with(0, &(base + offset).to_le_bytes())
                        }
                        Err(kr) => reply_simple(kr),
                    },
                }
            } else {
                let r = vm_allocate(&mut addr as *mut u64 as u64, size, flags, mask);
                reply_with(r, &addr.to_le_bytes())
            }
        }
        4816 | 4815 => vm_region(id, m),
        4808 => {
            // mach_vm_read_overwrite(target, address, size, data) -> outsize
            let (addr, size, data) = (u64_at(m, b), u64_at(m, b + 8), u64_at(m, b + 16));
            unsafe { std::ptr::copy(addr as *const u8, data as *mut u8, size as usize) };
            reply_with(0, &size.to_le_bytes())
        }
        _ => {
            super::note("mig", id as i64, false);
            super::log(&format!(
                "unimplemented MIG routine {id} ({}) on {:?}",
                mig_name(id),
                kind_name(_kind)
            ));
            reply_simple(MIG_BAD_ID as u32)
        }
    })
}

fn kind_name(k: &Kind) -> &'static str {
    match k {
        Kind::Task => "task",
        Kind::Host => "host",
        Kind::Thread(_) => "thread",
        Kind::Semaphore(_) => "semaphore",
        Kind::Voucher => "voucher",
        Kind::Clock => "clock",
        Kind::Bootstrap => "bootstrap",
        Kind::Service(_) => "service",
        Kind::Sink(_) => "sink",
        Kind::SinkPeer(_) => "sink-peer",
        _ => "port",
    }
}

impl std::fmt::Debug for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(kind_name(self))
    }
}

/// mach_vm_remap(target, *address, size, mask, flags, src_task, src_address, copy, inheritance)
/// -> address, cur_protection, max_protection. Sable gives the target a private
/// copy of the source pages with the same protections (libobjc's block
/// trampolines remap their code+data page pair and then write the new data
/// page only).
fn vm_remap(m: &[u8]) -> Vec<u8> {
    let o = 24 + 4 + 12 + 8;
    let (want, size, mask, flags) = (
        u64_at(m, o),
        u64_at(m, o + 8),
        u64_at(m, o + 16),
        u32_at(m, o + 24),
    );
    let src = u64_at(m, o + 28);
    crate::trace!(
        "mach_vm_remap want {want:#x} size {size:#x} mask {mask:#x} flags {flags:#x} src {src:#x} copy {} inherit {}",
        u32_at(m, o + 36),
        u32_at(m, o + 40)
    );
    let size = mem::round_up(size, mem::PAGE);
    let anywhere = flags & 1 != 0;
    let align = if mask > 0 {
        (mask + 1).max(mem::PAGE)
    } else {
        mem::PAGE
    };
    let copy = u32_at(m, o + 36) != 0;
    if !copy {
        // shared: both addresses see the same pages (AttributeGraph grows its
        // tables this way and keeps using the old addresses)
        let prot = mem::SPACE
            .lock()
            .unwrap()
            .find(src)
            .map_or(3, |(_, r)| r.prot);
        return match mem::alias(
            src,
            if anywhere { None } else { Some(want) },
            size,
            align,
            prot,
        ) {
            Ok(dst) => {
                let mut body = dst.to_le_bytes().to_vec();
                body.extend((prot as u32).to_le_bytes());
                let max = mem::SPACE
                    .lock()
                    .unwrap()
                    .find(dst)
                    .map_or(7, |(_, r)| r.max_prot);
                body.extend(max.to_le_bytes());
                reply_with(0, &body)
            }
            Err(_) => reply_with(KERN_NO_SPACE, &[0u8; 16]),
        };
    }
    let dst = match mem::map_anon(
        if anywhere { None } else { Some(want) },
        size,
        3,
        align,
        super::kstats::TAG_REMAP,
    ) {
        Ok(a) => a,
        Err(_) => return reply_with(KERN_NO_SPACE, &[0u8; 16]),
    };
    unsafe { std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, size as usize) };
    // same protections, page by page
    let mut cur = 7u32;
    let mut a = 0;
    while a < size {
        let prot = mem::SPACE
            .lock()
            .unwrap()
            .find(src + a)
            .map_or(3, |(_, r)| r.prot);
        cur &= prot as u32;
        let _ = mem::protect(dst + a, mem::PAGE, prot);
        if prot & 4 != 0 {
            sys::flush_icache(dst + a, mem::PAGE);
        }
        a += mem::PAGE;
    }
    let mut body = dst.to_le_bytes().to_vec();
    body.extend(cur.to_le_bytes());
    body.extend(7u32.to_le_bytes());
    reply_with(0, &body)
}

fn vm_region(id: u32, m: &[u8]) -> Vec<u8> {
    // mach_vm_region(target, address, flavor, count) -> address, size, info, count, object_name(port)
    let b = 32;
    let addr = u64_at(m, b);
    let hit = mem::SPACE.lock().unwrap().next_from(addr);
    let Some((start, r)) = hit else {
        return reply_simple(KERN_INVALID_ADDRESS);
    };
    // complex reply: header, body(1), port desc(object_name), NDR, address, size, count, info
    let mut out = vec![0u8; 24];
    out[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend([0u8; 12]);
    out.extend(NDR);
    out.extend(start.to_le_bytes());
    out.extend(r.len.to_le_bytes());
    if id == 4815 {
        // region_recurse: nesting depth then info
        out.extend(0u32.to_le_bytes());
    }
    let cnt = 9u32;
    out.extend(cnt.to_le_bytes());
    let mut info = vec![0u8; cnt as usize * 4];
    info[0..4].copy_from_slice(&(r.prot as u32).to_le_bytes());
    info[4..8].copy_from_slice(&r.max_prot.to_le_bytes());
    out.extend(info);
    out
}

fn host_info_bytes(flavor: u32, info: &mut [u8]) -> usize {
    let n = super::commpage::ncpus() as u32;
    match flavor {
        1 => {
            // HOST_BASIC_INFO: max_cpus, avail_cpus, memory_size, cpu_type, cpu_subtype, cpu_threadtype, physical_cpu, physical_cpu_max, logical_cpu, logical_cpu_max, max_mem
            let vals: [u32; 10] = [n, n, 0x8000_0000, 0x0100_000c, 2, 1, n, n, n, n];
            for (i, v) in vals.iter().enumerate() {
                if (i + 1) * 4 <= info.len() {
                    info[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            if info.len() >= 48 {
                info[40..48].copy_from_slice(&super::commpage::memsize().to_le_bytes());
            }
            (info.len() / 4).min(12)
        }
        3 | 5 => {
            // HOST_SCHED_INFO / HOST_PRIORITY_INFO
            info.len() / 4
        }
        _ => 0,
    }
}

static PID_VERSION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub fn set_pid_version(version: u32) {
    PID_VERSION.store(version, std::sync::atomic::Ordering::Relaxed);
}

pub fn pid_version() -> u32 {
    PID_VERSION.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn audit_token() -> [u32; 8] {
    // auid, euid, egid, ruid, rgid, pid, asid, pidversion
    let pid = unsafe { sys::getpid() } as u32;
    let id = |n| sys::call(n, [0; 6]).unwrap_or(0) as u32;
    let (uid, gid, euid, egid) = (
        id(sys::nr::GETUID),
        id(sys::nr::GETGID),
        id(sys::nr::GETEUID),
        id(sys::nr::GETEGID),
    );
    [uid, euid, egid, uid, gid, pid, pid, pid_version()]
}

fn put32(info: &mut [u8], i: usize, v: u32) {
    if (i + 1) * 4 <= info.len() {
        info[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
}

fn put64(info: &mut [u8], byte: usize, v: u64) {
    if byte + 8 <= info.len() {
        info[byte..byte + 8].copy_from_slice(&v.to_le_bytes());
    }
}

fn task_info_bytes(flavor: u32, info: &mut [u8]) -> (u32, usize) {
    let words = info.len() / 4;
    match flavor {
        15 => {
            // TASK_AUDIT_TOKEN
            for (i, v) in audit_token().iter().enumerate() {
                put32(info, i, *v);
            }
            (0, words.min(8))
        }
        17 => {
            // TASK_DYLD_INFO: all_image_info_addr, all_image_info_size, all_image_info_format
            put64(info, 0, super::helpers::process_info());
            put64(info, 8, 0x200);
            put32(info, 4, 1); // TASK_DYLD_ALL_IMAGE_INFO_64
            (0, words.min(5))
        }
        20 => {
            // MACH_TASK_BASIC_INFO: virtual, resident, resident_max, user_time, system_time, policy, suspend_count
            put64(info, 0, 1 << 32);
            put64(info, 8, 64 << 20);
            put64(info, 16, 64 << 20);
            (0, words.min(12))
        }
        22 => {
            // TASK_VM_INFO: virtual_size, region_count, page_size, resident_size, ...
            put64(info, 0, 1 << 32);
            put32(info, 3, 0x4000);
            put64(info, 16, 64 << 20);
            (0, words)
        }
        _ => {
            crate::trace!("task_info flavor {flavor}");
            (0, words)
        }
    }
}

fn thread_info_bytes(flavor: u32, info: &mut [u8]) -> (u32, usize) {
    match flavor {
        4 => {
            // THREAD_IDENTIFIER_INFO: thread_id, thread_handle, dispatch_qaddr
            let tid = super::cur(|t| t.linux_tid) as u64;
            if info.len() >= 8 {
                info[0..8].copy_from_slice(&tid.to_le_bytes());
            }
            (0, (info.len() / 4).min(6))
        }
        _ => (0, info.len() / 4),
    }
}

pub fn task_info(_task: u32, flavor: u32, out: u64, cntp: u64) -> u32 {
    let cnt = rd32(cntp) as usize;
    let mut info = vec![0u8; cnt * 4];
    let (r, n) = task_info_bytes(flavor, &mut info);
    wr_bytes(out, &info[..n * 4]);
    wr32(cntp, n as u32);
    r
}

pub fn thread_info(_thread: u32, flavor: u32, out: u64, cntp: u64) -> u32 {
    let cnt = rd32(cntp) as usize;
    let mut info = vec![0u8; cnt * 4];
    let (r, n) = thread_info_bytes(flavor, &mut info);
    wr_bytes(out, &info[..n * 4]);
    wr32(cntp, n as u32);
    r
}
