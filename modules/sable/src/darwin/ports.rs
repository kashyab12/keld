//! Mach port rights in the task's name space, after XNU's ipc_right.c and
//! ipc_port.c (read for semantics): user references on send and dead-name
//! rights, send-once rights as names of their own, dead names left by a
//! destroyed receive right, and the dead-name, no-senders and send-once
//! notifications.
//!
//! Exact counts are kept only for receive rights the guest allocated
//! (`Port::tracked`): every send right to those is made by this task
//! (insert_right, extract_right, message dispositions), so the counts and
//! the errors can be XNU's. Kernel and service ports get rights from many
//! places Sable does not count (MIG replies, bootstrap lookups,
//! mach_thread_self), and libdispatch treats a failed mach_port_deallocate
//! as a crash, so operations on them stay lenient (KERN_SUCCESS).
//!
//! A proxy for a port in another Sable process (`Kind::Remote`, bridge.rs)
//! that came in a message is tracked too: its send references are counted
//! here, and when the last goes (deallocate, mod_refs, mach_port_destroy, a
//! message carrying it destroyed unreceived) the name goes and the bridge
//! gives the rights back to the port's owner (`bridge::proxy_released`),
//! whose no-senders count then falls as XNU's would.

use super::mach::{
    KERN_INVALID_NAME, KERN_INVALID_RIGHT, KERN_SUCCESS, Kind, MSG_CV, Port, Space, with,
};

pub const KERN_INVALID_VALUE: u32 = 18;
pub const KERN_ALREADY_IN_SET: u32 = 11;
/// internal: mod_refs releasing a send-once right (done by deallocate)
const SEND_ONCE_RELEASE: u32 = u32::MAX;

pub const MACH_PORT_RIGHT_SEND: u32 = 0;
pub const MACH_PORT_RIGHT_RECEIVE: u32 = 1;
pub const MACH_PORT_RIGHT_SEND_ONCE: u32 = 2;
pub const MACH_PORT_RIGHT_PORT_SET: u32 = 3;
pub const MACH_PORT_RIGHT_DEAD_NAME: u32 = 4;

const MACH_NOTIFY_PORT_DESTROYED: u32 = 0o105;
const MACH_NOTIFY_NO_SENDERS: u32 = 0o106;
const MACH_NOTIFY_SEND_ONCE: u32 = 0o107;
const MACH_NOTIFY_DEAD_NAME: u32 = 0o110;

const TYPE_SEND: u32 = 0x0001_0000;
const TYPE_RECEIVE: u32 = 0x0002_0000;
const TYPE_SEND_ONCE: u32 = 0x0004_0000;
const TYPE_PORT_SET: u32 = 0x0008_0000;
const TYPE_DEAD_NAME: u32 = 0x0010_0000;

fn holds_receive(k: &Kind) -> bool {
    matches!(k, Kind::Receive | Kind::Timer | Kind::SinkPeer(_))
}

/// A name that was never handed out (for KERN_INVALID_NAME). Names Sable
/// destroyed earlier stay lenient: XNU would often still hold a dead name
/// there that Sable does not keep for untracked ports.
fn never_allocated(s: &Space, name: u32) -> bool {
    name & 0xff != 3 || (name >> 8) >= s.next
}

/// Queue a kernel notification on `port`, as the receiver sees it: remote
/// MACH_PORT_NULL, local the notification port (a send-once right the kernel
/// consumed), `body` after the NDR record.
fn post(s: &mut Space, port: u32, id: u32, body: Option<u32>) {
    let mut m = vec![0u8; 24];
    m[0..4].copy_from_slice(&(18u32 << 8).to_le_bytes()); // local: PORT_SEND_ONCE
    m[12..16].copy_from_slice(&port.to_le_bytes());
    m[20..24].copy_from_slice(&id.to_le_bytes());
    if let Some(v) = body {
        m.extend([0, 0, 0, 0, 1, 0, 0, 0]); // NDR_record
        m.extend(v.to_le_bytes());
    }
    let len = m.len() as u32;
    m[4..8].copy_from_slice(&len.to_le_bytes());
    if let Some(p) = s.ports.get_mut(&port) {
        if holds_receive(&p.kind) {
            p.queue.push_back(m.into());
        }
    }
}

fn wake() {
    MSG_CV.notify_all();
    super::kq::poke();
    flush_released();
}

/// Tracked proxies whose last send right went, and receive rights that were
/// destroyed, for the bridge (told outside the port-space lock).
static RELEASED: std::sync::Mutex<Vec<(u32, Kind)>> = std::sync::Mutex::new(Vec::new());
static DESTROYED: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// Tell the bridge: released proxies give their rights back to the ports'
/// owners, and peers holding rights to destroyed ports learn they died.
pub fn flush_released() {
    let v = std::mem::take(&mut *RELEASED.lock().unwrap());
    for (name, kind) in v {
        super::bridge::proxy_released(name, kind);
    }
    let v = std::mem::take(&mut *DESTROYED.lock().unwrap());
    for name in v {
        super::bridge::destroyed(name);
    }
}

/// No send rights left anywhere and a no-senders request: notify (once).
/// A tracked proxy with no send rights left is released instead.
fn maybe_no_senders(s: &mut Space, name: u32) {
    let Some(p) = s.ports.get_mut(&name) else {
        return;
    };
    if !p.tracked || p.srefs > 0 || p.transit > 0 {
        return;
    }
    if matches!(p.kind, Kind::MemoryEntry) {
        s.ports.remove(&name);
        return;
    }
    if let Kind::Remote { .. } = p.kind {
        let p = s.ports.remove(&name).unwrap();
        RELEASED.lock().unwrap().push((name, p.kind));
        return;
    }
    if let Some(notify) = p.nsreq.take() {
        let mscount = p.mscount;
        post(s, notify, MACH_NOTIFY_NO_SENDERS, Some(mscount));
    }
}

/// The receive right of `name` goes (mod_refs -1, destruct, destroy).
/// Untracked ports simply disappear. A tracked one becomes a dead name
/// holding its send references plus one per dead-name request; each request
/// gets its notification; queued messages are destroyed; it leaves its sets.
pub fn destroy_receive(s: &mut Space, name: u32) {
    let Some(p) = s.ports.get_mut(&name) else {
        return;
    };
    let sets = std::mem::take(&mut p.sets);
    for set in sets {
        if let Some(Port {
            kind: Kind::PortSet(m),
            ..
        }) = s.ports.get_mut(&set)
        {
            m.retain(|x| *x != name);
        }
    }
    let p = s.ports.get_mut(&name).unwrap();
    let queued: Vec<Vec<u8>> = p.queue.drain(..).map(|m| m.bytes).collect();
    if holds_receive(&p.kind) {
        DESTROYED.lock().unwrap().push(name);
    }
    if !p.tracked {
        s.ports.remove(&name);
        release_queue(s, queued);
        return;
    }
    let p = s.ports.get_mut(&name).unwrap();
    let reqs = std::mem::take(&mut p.dnreqs);
    let drefs = p.srefs + reqs.len() as u32;
    let nsreq = p.nsreq.take();
    // send-once names to it die with it
    let sonames: Vec<u32> = s
        .ports
        .iter()
        .filter(|(_, q)| matches!(q.kind, Kind::SendOnce(t) if t == name))
        .map(|(n, _)| *n)
        .collect();
    for n in sonames {
        let q = s.ports.get_mut(&n).unwrap();
        q.kind = Kind::DeadName;
        q.drefs = 1;
    }
    if drefs == 0 {
        s.ports.remove(&name);
    } else {
        let p = s.ports.get_mut(&name).unwrap();
        *p = Port::new(Kind::DeadName);
        p.drefs = drefs;
    }
    // a no-senders request dies with the receive right (its send-once right
    // is destroyed: XNU then sends a send-once notification to it)
    if let Some(notify) = nsreq {
        post(s, notify, MACH_NOTIFY_SEND_ONCE, None);
    }
    for notify in reqs {
        post(s, notify, MACH_NOTIFY_DEAD_NAME, Some(name));
    }
    release_queue(s, queued);
}

/// mach_port_allocate / construct of a receive right: exact accounting.
pub fn track(name: u32) {
    with(|s| {
        if let Some(p) = s.ports.get_mut(&name) {
            p.tracked = true;
        }
    });
}

/// mach_port_deallocate(task, name).
pub fn deallocate(name: u32) -> u32 {
    let r = with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return if name != 0 && never_allocated(s, name) {
                KERN_INVALID_NAME
            } else {
                KERN_SUCCESS
            };
        };
        match p.kind {
            Kind::SendOnce(t) => {
                s.ports.remove(&name);
                if let Some(q) = s.ports.get_mut(&t) {
                    q.sorights = q.sorights.saturating_sub(1);
                }
                post(s, t, MACH_NOTIFY_SEND_ONCE, None);
                KERN_SUCCESS
            }
            Kind::DeadName => {
                p.drefs = p.drefs.saturating_sub(1);
                if p.drefs == 0 {
                    s.ports.remove(&name);
                }
                KERN_SUCCESS
            }
            _ if p.tracked => {
                if p.srefs == 0 {
                    return KERN_INVALID_RIGHT;
                }
                p.srefs -= 1;
                maybe_no_senders(s, name);
                KERN_SUCCESS
            }
            _ => KERN_SUCCESS,
        }
    });
    wake();
    r
}

/// mach_port_mod_refs(task, name, right, delta).
pub fn mod_refs(name: u32, right: u32, delta: i32) -> u32 {
    let r = with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return if never_allocated(s, name) {
                KERN_INVALID_NAME
            } else {
                KERN_SUCCESS
            };
        };
        match right {
            MACH_PORT_RIGHT_RECEIVE => {
                if !holds_receive(&p.kind) {
                    return if p.tracked {
                        KERN_INVALID_RIGHT
                    } else {
                        KERN_SUCCESS
                    };
                }
                if delta < 0 {
                    destroy_receive(s, name);
                } else if delta > 0 {
                    return KERN_INVALID_VALUE;
                }
                KERN_SUCCESS
            }
            MACH_PORT_RIGHT_SEND => {
                if let Kind::DeadName = p.kind {
                    // send rights of a dead port are dead names now
                    return mod_dead(s, name, delta);
                }
                if !p.tracked {
                    return KERN_SUCCESS;
                }
                let n = p.srefs as i64 + delta as i64;
                if n < 0 {
                    return KERN_INVALID_VALUE;
                }
                if p.srefs == 0 && delta > 0 {
                    return KERN_INVALID_RIGHT;
                }
                p.srefs = n as u32;
                maybe_no_senders(s, name);
                KERN_SUCCESS
            }
            MACH_PORT_RIGHT_DEAD_NAME => {
                if !matches!(p.kind, Kind::DeadName) {
                    return KERN_INVALID_RIGHT;
                }
                mod_dead(s, name, delta)
            }
            MACH_PORT_RIGHT_PORT_SET => {
                let Kind::PortSet(members) = &p.kind else {
                    return KERN_INVALID_RIGHT;
                };
                if delta < 0 {
                    let members = members.clone();
                    s.ports.remove(&name);
                    for m in members {
                        if let Some(q) = s.ports.get_mut(&m) {
                            q.sets.retain(|x| *x != name);
                        }
                    }
                }
                KERN_SUCCESS
            }
            MACH_PORT_RIGHT_SEND_ONCE => {
                if !matches!(p.kind, Kind::SendOnce(_)) {
                    return KERN_INVALID_RIGHT;
                }
                if delta < 0 {
                    return SEND_ONCE_RELEASE;
                }
                KERN_SUCCESS
            }
            _ => KERN_INVALID_VALUE,
        }
    });
    let r = if r == SEND_ONCE_RELEASE {
        deallocate(name)
    } else {
        r
    };
    wake();
    r
}

fn mod_dead(s: &mut Space, name: u32, delta: i32) -> u32 {
    let p = s.ports.get_mut(&name).unwrap();
    let n = p.drefs as i64 + delta as i64;
    if n < 0 {
        return KERN_INVALID_VALUE;
    }
    p.drefs = n as u32;
    if p.drefs == 0 {
        s.ports.remove(&name);
    }
    KERN_SUCCESS
}

/// mach_port_get_refs(task, name, right) -> (kr, refs).
pub fn get_refs(name: u32, right: u32) -> (u32, u32) {
    with(|s| {
        let Some(p) = s.ports.get(&name) else {
            return (KERN_INVALID_NAME, 0);
        };
        let n = match right {
            MACH_PORT_RIGHT_RECEIVE => holds_receive(&p.kind) as u32,
            MACH_PORT_RIGHT_SEND => match p.kind {
                Kind::DeadName | Kind::SendOnce(_) | Kind::PortSet(_) => 0,
                _ if p.tracked => p.srefs,
                _ if holds_receive(&p.kind) => 0,
                _ => 1,
            },
            MACH_PORT_RIGHT_SEND_ONCE => matches!(p.kind, Kind::SendOnce(_)) as u32,
            MACH_PORT_RIGHT_PORT_SET => matches!(p.kind, Kind::PortSet(_)) as u32,
            MACH_PORT_RIGHT_DEAD_NAME => {
                if matches!(p.kind, Kind::DeadName) {
                    p.drefs.max(1)
                } else {
                    0
                }
            }
            _ => return (KERN_INVALID_VALUE, 0),
        };
        (KERN_SUCCESS, n)
    })
}

/// mach_port_type(task, name) -> (kr, type).
pub fn port_type(name: u32) -> (u32, u32) {
    with(|s| {
        let Some(p) = s.ports.get(&name) else {
            return (KERN_INVALID_NAME, 0);
        };
        let t = match p.kind {
            Kind::PortSet(_) => TYPE_PORT_SET,
            Kind::DeadName => TYPE_DEAD_NAME,
            Kind::SendOnce(_) => TYPE_SEND_ONCE,
            ref k if holds_receive(k) => {
                if p.tracked {
                    TYPE_RECEIVE | if p.srefs > 0 { TYPE_SEND } else { 0 }
                } else {
                    TYPE_RECEIVE | TYPE_SEND
                }
            }
            _ => TYPE_SEND,
        };
        (KERN_SUCCESS, t)
    })
}

/// mach_port_insert_right(task, name, poly, disposition) within the task.
pub fn insert_right(name: u32, poly: u32, disp: u32) -> u32 {
    with(|s| {
        if name != poly {
            return KERN_SUCCESS; // renaming rights: not modelled
        }
        let Some(p) = s.ports.get_mut(&name) else {
            return if never_allocated(s, name) {
                KERN_INVALID_NAME
            } else {
                KERN_SUCCESS
            };
        };
        if !p.tracked {
            return KERN_SUCCESS;
        }
        match disp {
            20 if !holds_receive(&p.kind) => return KERN_INVALID_RIGHT,
            20 => {
                // MAKE_SEND
                p.srefs += 1;
                p.mscount += 1;
            }
            19 if p.srefs > 0 => p.srefs += 1, // COPY_SEND
            17 if p.srefs > 0 => {}            // MOVE_SEND onto itself
            19 | 17 => return KERN_INVALID_RIGHT,
            _ => {}
        }
        KERN_SUCCESS
    })
}

/// mach_port_extract_right for a send-once right: a new name holding it.
/// Other dispositions keep the same name (the right stays in this task);
/// MAKE_SEND / COPY_SEND add a send reference to it.
pub fn extract_right(name: u32, disp: u32) -> Result<(u32, u32), u32> {
    let r = with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return Err(KERN_INVALID_NAME);
        };
        let recv = holds_receive(&p.kind);
        match disp {
            21 if recv => {
                // MAKE_SEND_ONCE
                p.sorights += 1;
                let n = s.alloc(Kind::SendOnce(name));
                Ok((n, 18))
            }
            20 if recv => {
                if p.tracked {
                    p.srefs += 1;
                    p.mscount += 1;
                }
                Ok((name, 17))
            }
            19 => {
                if p.tracked {
                    if p.srefs == 0 {
                        return Err(KERN_INVALID_RIGHT);
                    }
                    p.srefs += 1;
                }
                Ok((name, 17))
            }
            d => Ok((name, super::mach::received_disposition_pub(d))),
        }
    });
    wake();
    r
}

/// mach_port_request_notification(task, name, msgid, sync, notify) ->
/// previous notification port (0: none).
pub fn request_notification(name: u32, msgid: u32, sync: u32, notify: u32) -> Result<u32, u32> {
    let r = with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return Err(KERN_INVALID_NAME);
        };
        match msgid {
            MACH_NOTIFY_DEAD_NAME => {
                if matches!(p.kind, Kind::DeadName) {
                    // already dead: notify right away (XNU with sync != 0;
                    // without it, KERN_INVALID_ARGUMENT)
                    if sync == 0 {
                        return Err(super::mach::KERN_INVALID_ARGUMENT);
                    }
                    p.drefs += 1;
                    post(s, notify, MACH_NOTIFY_DEAD_NAME, Some(name));
                    return Ok(0);
                }
                if p.tracked && notify != 0 {
                    p.dnreqs.push(notify);
                }
                Ok(0)
            }
            MACH_NOTIFY_NO_SENDERS => {
                let prev = if notify == 0 {
                    p.nsreq.take()
                } else {
                    p.nsreq.replace(notify)
                };
                // no senders already (and sync <= mscount): notify now
                if p.tracked && notify != 0 && p.srefs == 0 && p.transit == 0 && sync <= p.mscount {
                    maybe_no_senders(s, name);
                }
                Ok(prev.unwrap_or(0))
            }
            MACH_NOTIFY_PORT_DESTROYED => Ok(0),
            _ => Err(super::mach::KERN_INVALID_ARGUMENT),
        }
    });
    wake();
    r
}

/// A send right of `name` leaves this task in a message being queued
/// (disposition as the sender gave it). Returns whether it was counted.
pub fn send_right_out(s: &mut Space, name: u32, disp: u32) {
    let Some(p) = s.ports.get_mut(&name) else {
        return;
    };
    if !p.tracked {
        return;
    }
    match disp {
        20 => {
            p.mscount += 1;
            p.transit += 1;
        }
        19 => p.transit += 1,
        17 => {
            p.srefs = p.srefs.saturating_sub(1);
            p.transit += 1;
        }
        _ => {}
    }
}

/// Send rights to `name` held by another Sable process (a peer over the
/// Mach bridge, bridge.rs) count as in transit: `delta` > 0 adds them, < 0
/// takes them back (the peer gave them back or went away), which may send
/// the no-senders notification.
pub fn remote_rights(name: u32, delta: i32) {
    with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return;
        };
        if !p.tracked {
            return;
        }
        if delta >= 0 {
            p.transit += delta as u32;
        } else {
            p.transit = p.transit.saturating_sub(delta.unsigned_abs());
            maybe_no_senders(s, name);
        }
    });
    wake();
}

/// A queued message carrying a send right of `name` is received: the right
/// comes back into this task under the same name.
pub fn send_right_in(s: &mut Space, name: u32) {
    if let Some(p) = s.ports.get_mut(&name) {
        if p.tracked && p.transit > 0 {
            p.transit -= 1;
            p.srefs += 1;
        }
    }
}

// ---- the bridge's proxies (bridge.rs) ----

/// A send right to a proxy arrives from the peer in a message about to be
/// queued: tracked from now on, in transit until the message is received.
pub fn proxy_in(name: u32) {
    with(|s| {
        if let Some(p) = s.ports.get_mut(&name) {
            p.tracked = true;
            p.transit += 1;
        }
    });
}

/// A send right of a tracked proxy goes back to its port's owner in a
/// message (disposition as the sender gave it). True if it moved (so the
/// owner counts it back). A proxy left with no rights is gone afterwards:
/// `taken` gets it, for the caller to release after the message is sent.
pub fn proxy_out(name: u32, disp: u32, taken: &mut Option<Kind>) -> bool {
    with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return false;
        };
        if !p.tracked || disp != 17 || p.srefs == 0 {
            return false;
        }
        p.srefs -= 1;
        if p.srefs == 0 && p.transit == 0 {
            *taken = s.ports.remove(&name).map(|p| p.kind);
        }
        true
    })
}

/// mach_port_destroy on a tracked proxy: all its send rights go.
pub fn proxy_destroy(name: u32) -> bool {
    let r = with(|s| match s.ports.get_mut(&name) {
        Some(p) if matches!(p.kind, Kind::MemoryEntry) => {
            p.srefs = 0;
            maybe_no_senders(s, name);
            true
        }
        Some(p) if p.tracked && matches!(p.kind, Kind::Remote { .. }) => {
            p.srefs = 0;
            p.transit = 0;
            maybe_no_senders(s, name);
            true
        }
        _ => false,
    });
    wake();
    r
}

/// A tracked proxy's port is gone: it becomes a dead name as a local port's
/// send rights do (ports.rs destroy_receive), with its dead-name requests
/// notified. False for an untracked proxy (the bridge handles those).
pub fn proxy_died(name: u32) -> bool {
    let r = with(|s| match s.ports.get(&name) {
        Some(p) if p.tracked && matches!(p.kind, Kind::Remote { .. }) => {
            destroy_receive(s, name);
            true
        }
        _ => false,
    });
    wake();
    r
}

/// The receive right of `name` leaves for another process: the send rights
/// still here (references and in local messages), which the new owner
/// counts. The name stays as a proxy if any remain (its dead-name requests
/// stay with it), and goes otherwise. An untracked port's rights are
/// unknown: one, and the name stays.
pub fn move_out(name: u32) -> u32 {
    with(|s| {
        let Some(p) = s.ports.get_mut(&name) else {
            return 0;
        };
        if !p.tracked {
            return 1;
        }
        let count = p.srefs + p.transit;
        p.nsreq = None;
        if count == 0 {
            s.ports.remove(&name);
        }
        count
    })
}

/// A receive right moved here from another process, whose side holds
/// `count` send rights to it. Its make-send count starts again at 0, as
/// XNU's does when a receive right moves (ipc_port_clear_receiver).
pub fn moved_in(name: u32, count: u32) {
    with(|s| {
        if let Some(p) = s.ports.get_mut(&name) {
            p.tracked = true;
            p.mscount = 0;
            p.transit = count;
        }
    });
}

/// A message that came from the peer could not be queued: the send rights
/// it carries go as if it was destroyed unreceived.
pub fn drop_message(m: &[u8]) {
    with(|s| discard_message(s, m));
    wake();
}

/// mach_port_get_set_status(task, set) -> members.
pub fn set_members(set: u32) -> Result<Vec<u32>, u32> {
    with(|s| match s.ports.get(&set).map(|p| &p.kind) {
        Some(Kind::PortSet(m)) => Ok(m.clone()),
        Some(_) => Err(KERN_INVALID_RIGHT),
        None => Err(KERN_INVALID_NAME),
    })
}

/// mach_port_set_attributes MACH_PORT_LIMITS_INFO.
pub fn set_qlimit(name: u32, qlimit: u32) -> u32 {
    with(|s| match s.ports.get_mut(&name) {
        Some(p) if holds_receive(&p.kind) => {
            p.qlimit = qlimit.clamp(1, 1024);
            KERN_SUCCESS
        }
        Some(_) => KERN_INVALID_RIGHT,
        None => KERN_INVALID_NAME,
    })
}

/// mach_port_status_t for MACH_PORT_RECEIVE_STATUS: pset, seqno, mscount,
/// qlimit, msgcount, sorights, srights, pdrequest, nsrequest, flags.
pub fn receive_status(name: u32) -> Option<[u32; 10]> {
    with(|s| {
        let p = s.ports.get(&name)?;
        if !holds_receive(&p.kind) {
            return None;
        }
        Some([
            p.sets.first().copied().unwrap_or(0),
            p.seqno,
            p.mscount,
            if p.qlimit == 0 { 5 } else { p.qlimit }, // MACH_PORT_QLIMIT_DEFAULT
            p.queue.len() as u32,
            p.sorights,
            (!p.tracked || p.srefs > 0 || p.transit > 0) as u32,
            0,
            p.nsreq.is_some() as u32,
            0,
        ])
    })
}

/// Whether a send to `name` must wait: its explicit queue limit is reached.
pub fn queue_full(name: u32) -> bool {
    with(|s| {
        let target = match s.ports.get(&name).map(|p| &p.kind) {
            Some(Kind::SendOnce(t)) => *t,
            _ => name,
        };
        s.ports
            .get(&target)
            .is_some_and(|p| p.qlimit > 0 && p.queue.len() as u32 >= p.qlimit)
    })
}

/// A send through a send-once name: consume it, return the port it names.
pub fn take_send_once(s: &mut Space, name: u32) -> Option<u32> {
    match s.ports.get(&name).map(|p| p.kind.clone()) {
        Some(Kind::SendOnce(t)) => {
            s.ports.remove(&name);
            if let Some(q) = s.ports.get_mut(&t) {
                q.sorights = q.sorights.saturating_sub(1);
            }
            Some(t)
        }
        _ => None,
    }
}

/// The send rights a message carries (it is in the receiver's view: header
/// swapped, dispositions as received), with how the sender gave them.
/// `lbits`: the sender's disposition of its reply port (now msgh_remote).
pub fn send_rights_sent(m: &[u8], lbits: u32) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    let reply = u32::from_le_bytes(m[8..12].try_into().unwrap());
    if reply != 0 && matches!(lbits, 17 | 19 | 20) {
        v.push((reply, lbits));
    }
    for (name, disp) in port_descriptors(m) {
        if matches!(disp, 17 | 19 | 20) {
            v.push((name, disp));
        }
    }
    v
}

/// The send rights a queued message (as the receiver sees it) carries.
pub fn carried_send_rights(m: &[u8]) -> Vec<u32> {
    let mut v = Vec::new();
    let bits = u32::from_le_bytes(m[0..4].try_into().unwrap());
    let reply = u32::from_le_bytes(m[8..12].try_into().unwrap());
    if reply != 0 && bits & 0x1f == 17 {
        v.push(reply);
    }
    for (name, disp) in port_descriptors(m) {
        if disp == 17 {
            v.push(name);
        }
    }
    v
}

/// (name, disposition) of every port descriptor in a complex message.
fn port_descriptors(m: &[u8]) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    let bits = u32::from_le_bytes(m[0..4].try_into().unwrap());
    if bits & 0x8000_0000 == 0 || m.len() < 28 {
        return v;
    }
    let count = u32::from_le_bytes(m[24..28].try_into().unwrap()) as usize;
    let mut o = 28;
    for _ in 0..count {
        if o + 12 > m.len() {
            break;
        }
        match m[o + 11] {
            0 => {
                let name = u32::from_le_bytes(m[o..o + 4].try_into().unwrap());
                v.push((name, m[o + 10] as u32));
                o += 12;
            }
            1..=3 => o += 16,
            _ => break,
        }
    }
    v
}

/// Messages destroyed unreceived (their port died): their send rights go.
fn release_queue(s: &mut Space, msgs: Vec<Vec<u8>>) {
    for m in msgs {
        discard_message(s, &m);
    }
}

pub fn discard_message(s: &mut Space, m: &[u8]) {
    for name in carried_send_rights(m) {
        if let Some(p) = s.ports.get_mut(&name)
            && p.tracked
            && p.transit > 0
        {
            p.transit -= 1;
            maybe_no_senders(s, name);
        }
    }
}
