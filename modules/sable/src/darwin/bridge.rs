//! The Mach bridge between Sable processes: an app and the system daemons
//! it talks to (trustd, ...), each a Sable process of its own (daemons.rs).
//!
//! Each Sable process has one port namespace (mach.rs). A connection joins
//! two of them over a Unix stream socket. A port the other side owns appears
//! here as a proxy (`Kind::Remote`): a message sent to it is serialized,
//! with every right it carries, and queued on the real port over there.
//!
//! Rights in a message, as named on the wire by the sender:
//!   Mine(n)      a send or send-once right to the sender's port n: the
//!                receiver makes (or reuses) a proxy for it;
//!   Yours(n)     a right to the receiver's own port n (the sender holds a
//!                proxy): the receiver uses n itself, so names stay stable;
//!   YoursMoved(n) the same for a port whose receive right the receiver
//!                moved here, by the receiver's old name;
//!   Moved(n)     the receive right of the sender's port n: the receiver makes
//!                a real port for it, and the sender's n becomes a proxy for
//!                that one (`moved: true`), forwarding what was queued on it.
//! OOL memory travels by value; OOL port arrays element by element.
//!
//! Rights accounting joins ports.rs. Send rights a peer holds to one of our
//! tracked ports count as in transit there (`exported`, per connection):
//! made, copied or moved out to the peer, or held by it when the port's
//! receive right moved here (Moved carries that count). They come back when the peer moves one back, when its proxy's
//! last send reference goes (a Release frame with the rights that proxy
//! received, so rights still on the wire stay counted), and when the
//! connection closes. A proxy that came in a message is tracked in ports.rs
//! (user references, dead-name requests, a dead name when its port dies).
//! So the no-senders notification fires as XNU's would, once the last
//! sender anywhere is gone (that is how a daemon learns that a client went
//! away). A daemon's service port, looked up through the broker, stays an
//! untracked proxy: launchd would hold a send right to it anyway, and its
//! dead-name requests are kept here.

use super::mach::{self, Kind};
use super::sys::{self, nr};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_FRAME: usize = 256 << 20;
const F_HELLO: u8 = 1;
const F_PORT: u8 = 2;
const F_MSG: u8 = 3;
const F_DEAD: u8 = 4;
/// a proxy's last send reference went: (moved, peer's name, rights it got)
const F_RELEASE: u8 = 5;

const R_NULL: u8 = 0;
const R_MINE: u8 = 1;
const R_YOURS: u8 = 2;
const R_YOURS_MOVED: u8 = 3;
const R_MOVED: u8 = 4;
const R_DEAD: u8 = 5;
// A send right to a MAP_MEM_VM_COPY object, with its allowed protections
// and captured pages. Every recipient can map it after the creator exits.
const R_MEMORY_ENTRY: u8 = 6;

const NOTIFY_DEAD_NAME: u32 = 72;

struct Conn {
    fd: u64,
    /// serializes frame writes
    wlock: std::sync::Arc<Mutex<()>>,
    /// peer's port name -> our proxy for it
    proxy_for: HashMap<u32, u32>,
    /// receive rights the peer moved here: its old name -> our port
    moved_in: HashMap<u32, u32>,
    moved_in_rev: HashMap<u32, u32>,
    /// our tracked proxies -> send rights they received from the peer (and
    /// did not move back): what their Release gives back
    got: HashMap<u32, u32>,
    alive: bool,
}

#[derive(Default)]
struct State {
    conns: HashMap<u32, Conn>,
    /// our tracked ports the peers hold send rights to: name -> (connection -> rights)
    exported: HashMap<u32, HashMap<u32, u32>>,
    /// our ports that peers hold proxies for: name -> connections (told when it dies)
    holders: HashMap<u32, Vec<u32>>,
    /// dead-name requests on proxies: (proxy, msgid) -> notify port
    notify: HashMap<(u32, u32), u32>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static NEXT_CONN: AtomicU32 = AtomicU32::new(1);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap();
    f(g.get_or_insert_with(State::default))
}

// ---- framing ----

fn write_all(fd: u64, b: &[u8]) -> bool {
    let mut off = 0;
    while off < b.len() {
        match sys::call(
            nr::SENDTO,
            [
                fd,
                b[off..].as_ptr() as u64,
                (b.len() - off) as u64,
                0x4000,
                0,
                0,
            ],
        ) {
            Ok(n) => off += n as usize,
            Err(4) => continue,
            Err(_) => return false,
        }
    }
    true
}

fn read_exact(fd: u64, b: &mut [u8]) -> bool {
    let mut off = 0;
    while off < b.len() {
        match sys::call(
            nr::RECVFROM,
            [
                fd,
                b[off..].as_mut_ptr() as u64,
                (b.len() - off) as u64,
                0,
                0,
                0,
            ],
        ) {
            Ok(0) => return false,
            Ok(n) => off += n as usize,
            Err(4) => continue,
            Err(_) => return false,
        }
    }
    true
}

pub fn send_frame(fd: u64, ty: u8, payload: &[u8]) -> bool {
    let mut f = Vec::with_capacity(5 + payload.len());
    f.extend(((payload.len() + 1) as u32).to_le_bytes());
    f.push(ty);
    f.extend_from_slice(payload);
    write_all(fd, &f)
}

pub fn read_frame(fd: u64) -> Option<(u8, Vec<u8>)> {
    let mut l = [0u8; 4];
    if !read_exact(fd, &mut l) {
        return None;
    }
    let len = u32::from_le_bytes(l) as usize;
    if len == 0 || len > MAX_FRAME {
        return None;
    }
    let mut b = vec![0u8; len];
    if !read_exact(fd, &mut b) {
        return None;
    }
    let ty = b[0];
    b.remove(0);
    Some((ty, b))
}

fn conn_send(conn: u32, ty: u8, payload: &[u8]) -> bool {
    let Some((fd, lock)) = with(|s| {
        s.conns
            .get(&conn)
            .filter(|c| c.alive)
            .map(|c| (c.fd, c.wlock.clone()))
    }) else {
        return false;
    };
    let _g = lock.lock().unwrap();
    send_frame(fd, ty, payload)
}

struct Rd<'a> {
    b: &'a [u8],
    o: usize,
}

impl<'a> Rd<'a> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.o)?;
        self.o += 1;
        Some(v)
    }
    fn u32(&mut self) -> Option<u32> {
        let v = u32::from_le_bytes(self.b.get(self.o..self.o + 4)?.try_into().ok()?);
        self.o += 4;
        Some(v)
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        let v = self.b.get(self.o..self.o + n)?;
        self.o += n;
        Some(v)
    }
}

// ---- rights ----

/// Name a right we send to `conn`. `sdisp` is the disposition the sender
/// gave (MOVE_RECEIVE 16, MOVE_SEND 17, MOVE_SEND_ONCE 18, COPY_SEND 19,
/// MAKE_SEND 20, MAKE_SEND_ONCE 21); on the wire with the one the receiver
/// holds. Moving a receive right turns our port into a proxy.
fn encode_right(
    out: &mut Vec<u8>,
    conn: u32,
    name: u32,
    sdisp: u32,
    entry: Option<&(u32, std::sync::Arc<[u8]>)>,
) {
    let disp = mach::received_disposition_pub(sdisp);
    let push = |out: &mut Vec<u8>, tag: u8, n: u32| {
        out.push(tag);
        out.extend(n.to_le_bytes());
        out.push(disp as u8);
        out.push(sdisp as u8);
    };
    if name == 0 || name == !0 {
        push(out, R_NULL, name);
        return;
    }
    // a send-once name stands for its port, and is used up
    if let Some(t) = mach::with(|s| super::ports::take_send_once(s, name)) {
        return encode_right(out, conn, t, 18, None);
    }
    match mach::kind_of(name) {
        None | Some(Kind::DeadName) => push(out, R_DEAD, name),
        Some(Kind::Remote {
            conn: c,
            peer,
            moved,
        }) if c == conn && disp != 16 => {
            // a moved send right goes back: the owner counts it back, and a
            // proxy left with none is released after this message
            let mut taken = None;
            if super::ports::proxy_out(name, sdisp, &mut taken) {
                with(|s| {
                    if let Some(g) = s.conns.get_mut(&conn).and_then(|c| c.got.get_mut(&name)) {
                        *g = g.saturating_sub(1);
                    }
                });
            }
            if let Some(kind) = taken {
                AFTER.with(|a| a.borrow_mut().push((name, kind)));
            }
            push(out, if moved { R_YOURS_MOVED } else { R_YOURS }, peer)
        }
        Some(_) if disp == 16 => {
            // the receive right leaves: what was queued goes with it, and so
            // do the send rights still here, counted
            let queued = mach::rekind(
                name,
                Kind::Remote {
                    conn,
                    peer: name,
                    moved: true,
                },
            )
            .unwrap_or_default();
            let count = super::ports::move_out(name);
            if count > 0 && mach::kind_of(name).is_some() {
                // a proxy now, holding those rights
                mach::with(|s| {
                    if let Some(p) = s.ports.get_mut(&name) {
                        p.tracked = true;
                    }
                });
                with(|s| {
                    if let Some(c) = s.conns.get_mut(&conn) {
                        c.got.insert(name, count);
                    }
                });
            }
            with(|s| {
                s.exported.remove(&name);
                if let Some(c) = s.conns.get_mut(&conn) {
                    // it may have come from there in the first place
                    if let Some(old) = c.moved_in_rev.remove(&name) {
                        c.moved_in.remove(&old);
                    }
                }
            });
            push(out, R_MOVED, name);
            out.extend(count.to_le_bytes());
            if !queued.is_empty() {
                // after this message, in order (the receiver knows the port by then)
                PENDING.lock().unwrap().push((conn, name, queued));
            }
        }
        Some(_) => {
            let back = with(|s| {
                s.conns
                    .get(&conn)
                    .and_then(|c| c.moved_in_rev.get(&name).copied())
            });
            if matches!(sdisp, 17 | 19 | 20) {
                // a send right leaves for the peer: in transit until it comes back
                let tracked = mach::with(|s| {
                    super::ports::send_right_out(s, name, sdisp);
                    s.ports.get(&name).is_some_and(|p| p.tracked)
                });
                if tracked {
                    with(|s| *s.exported.entry(name).or_default().entry(conn).or_default() += 1);
                }
            }
            match back {
                Some(old) => push(out, R_YOURS, old),
                None => {
                    with(|s| {
                        let h = s.holders.entry(name).or_default();
                        if !h.contains(&conn) {
                            h.push(conn);
                        }
                    });
                    if let Some((protection, bytes)) = entry {
                        push(out, R_MEMORY_ENTRY, name);
                        out.extend(protection.to_le_bytes());
                        out.extend((bytes.len() as u32).to_le_bytes());
                        out.extend_from_slice(bytes);
                    } else {
                        push(out, R_MINE, name)
                    }
                }
            }
        }
    }
}

thread_local! {
    /// Proxies a message being encoded on this thread used up: released
    /// after the message is on the wire, so the owner counts the moved
    /// rights back first.
    static AFTER: std::cell::RefCell<Vec<(u32, Kind)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Messages that were queued on a port whose receive right just moved:
/// (connection, our old name, messages in the form we would have received).
static PENDING: Mutex<Vec<(u32, u32, Vec<Vec<u8>>)>> = Mutex::new(Vec::new());

/// One right as the peer named it, read off the wire.
struct WireRight<'a> {
    entry: Option<(u32, &'a [u8])>,
    tag: u8,
    n: u32,
    /// the disposition the receiver holds
    disp: u8,
    /// the disposition the sender gave
    sdisp: u8,
    /// Moved: the send rights the sender's side still holds
    moved: u32,
}

fn read_right<'a>(r: &mut Rd<'a>) -> Option<WireRight<'a>> {
    let (tag, n, disp, sdisp) = (r.u8()?, r.u32()?, r.u8()?, r.u8()?);
    if tag == R_NULL && n != 0 && n != u32::MAX {
        return None;
    }
    let moved = if tag == R_MOVED { r.u32()? } else { 0 };
    let entry = if tag == R_MEMORY_ENTRY {
        let prot = r.u32()?;
        let bytes = r.bytes()?;
        if disp != 17
            || !matches!(sdisp, 17 | 19)
            || prot & !3 != 0
            || bytes.is_empty()
            || bytes.len() > super::mem::MAX_ENTRY_SIZE
            || !bytes.len().is_multiple_of(super::mem::PAGE as usize)
        {
            return None;
        }
        Some((prot, bytes))
    } else {
        None
    };
    Some(WireRight {
        entry,
        tag,
        n,
        disp,
        sdisp,
        moved,
    })
}

/// A send right of our port `name` the peer held comes back to us (moved),
/// or it gives back `n` of them (released): fewer in transit there.
fn take_back(conn: u32, name: u32, n: u32) -> u32 {
    with(|s| {
        let Some(e) = s.exported.get_mut(&name) else {
            return 0;
        };
        let Some(c) = e.get_mut(&conn) else {
            return 0;
        };
        let k = n.min(*c);
        *c -= k;
        if *c == 0 {
            e.remove(&conn);
            if e.is_empty() {
                s.exported.remove(&name);
            }
            // it holds no proxy for it any more: nothing to tell when it dies
            if let Some(h) = s.holders.get_mut(&name) {
                h.retain(|x| *x != conn);
                if h.is_empty() {
                    s.holders.remove(&name);
                }
            }
        }
        k
    })
}

/// Our name for a right the peer sent.
fn decode_right<'a>(conn: u32, w: &WireRight<'a>, entries: &mut Vec<(u32, u32, &'a [u8])>) -> u32 {
    let n = w.n;
    let send = matches!(w.sdisp, 17 | 19 | 20);
    match w.tag {
        R_NULL => n,
        R_DEAD => mach::new_port(Kind::DeadName),
        R_YOURS | R_YOURS_MOVED => {
            let name = if w.tag == R_YOURS {
                n
            } else {
                match with(|s| s.conns.get(&conn).and_then(|c| c.moved_in.get(&n).copied())) {
                    Some(p) => p,
                    None => return 0,
                }
            };
            let memory = mach::with(|s| s.ports.get(&name).is_some_and(|p| p.entry.is_some()));
            if memory
                && (!matches!(w.sdisp, 17 | 19)
                    || !with(|s| s.exported.get(&name).is_some_and(|e| e.contains_key(&conn))))
            {
                return 0;
            }
            if !memory && matches!(mach::kind_of(name), Some(Kind::Remote { .. })) {
                // our proxy for a port whose receive right we moved there:
                // a send right to it arrives, as for Mine
                if send {
                    proxy_got(conn, name);
                }
                return name;
            }
            // one of our ports comes back: a moved send right was counted in
            // transit already (now in this message); a copied one is new
            match w.sdisp {
                17 => {
                    take_back(conn, name, 1);
                }
                19 | 20 => super::ports::remote_rights(name, 1),
                _ => {}
            }
            name
        }
        R_MINE | R_MEMORY_ENTRY => {
            let known = with(|s| {
                s.conns
                    .get(&conn)
                    .and_then(|c| c.proxy_for.get(&n).copied())
            })
            .filter(|p| matches!(mach::kind_of(*p), Some(Kind::Remote { .. })));
            let p = known.unwrap_or_else(|| {
                let p = mach::new_port(Kind::Remote {
                    conn,
                    peer: n,
                    moved: false,
                });
                if let Some((protection, bytes)) = w.entry {
                    entries.push((p, protection, bytes));
                }
                with(|s| {
                    if let Some(c) = s.conns.get_mut(&conn) {
                        c.proxy_for.insert(n, p);
                    }
                });
                p
            });
            // a send right: counted on the proxy, given back when it goes
            // (a daemon's service port stays lenient)
            if send && !LENIENT.lock().unwrap().contains(&p) {
                proxy_got(conn, p);
            }
            p
        }
        R_MOVED => {
            let count = w.moved;
            let p = mach::new_port(Kind::Receive);
            // ours now, counted exactly: the peer's side holds `count` send rights
            super::ports::moved_in(p, count);
            with(|s| {
                if let Some(c) = s.conns.get_mut(&conn) {
                    c.moved_in.insert(n, p);
                    if count > 0 {
                        // it still has the name (a proxy for this port)
                        c.moved_in_rev.insert(p, n);
                    }
                }
                if count > 0 {
                    s.exported.entry(p).or_default().insert(conn, count);
                }
            });
            p
        }
        _ => 0,
    }
}

/// A send right to our proxy `p` arrives from the peer in a message.
fn proxy_got(conn: u32, p: u32) {
    super::ports::proxy_in(p);
    with(|s| {
        if let Some(c) = s.conns.get_mut(&conn) {
            *c.got.entry(p).or_default() += 1;
        }
    });
}

/// Proxies for daemons' service ports (from `connect`): never counted or
/// released.
static LENIENT: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// A tracked proxy's last send right went (ports.rs): give the rights it
/// received back to the port's owner.
pub fn proxy_released(name: u32, kind: Kind) {
    let Kind::Remote { conn, peer, moved } = kind else {
        return;
    };
    let got = with(|s| {
        s.notify.retain(|(p, _), _| *p != name);
        let c = s.conns.get_mut(&conn)?;
        if c.proxy_for.get(&peer) == Some(&name) {
            c.proxy_for.remove(&peer);
        }
        c.got.remove(&name)
    });
    crate::trace!(
        "bridge: proxy {name:#x} released ({got:?} rights to {peer:#x} on connection {conn})"
    );
    if let Some(n) = got.filter(|n| *n > 0) {
        let mut p = vec![moved as u8];
        p.extend(peer.to_le_bytes());
        p.extend(n.to_le_bytes());
        conn_send(conn, F_RELEASE, &p);
    }
}

/// The peer's proxy for our port went: the rights it got come back.
fn released(conn: u32, moved: bool, n: u32, count: u32) {
    let name = if moved {
        // its name for a receive right that moved here: gone from its side
        let p = with(|s| {
            let c = s.conns.get_mut(&conn)?;
            let p = c.moved_in.remove(&n)?;
            c.moved_in_rev.remove(&p);
            Some(p)
        });
        match p {
            Some(p) => p,
            None => return,
        }
    } else {
        n
    };
    let k = take_back(conn, name, count);
    if k > 0 {
        super::ports::remote_rights(name, -(k as i32));
    }
}

// ---- messages ----

/// Serialize a message being sent (sender's form) to a proxy.
fn encode_msg(conn: u32, peer: u32, moved: bool, m: &[u8]) -> Option<Vec<u8>> {
    let bits = u32::from_le_bytes(m[0..4].try_into().ok()?);
    let local = u32::from_le_bytes(m[12..16].try_into().ok()?);
    let id = u32::from_le_bytes(m[20..24].try_into().ok()?);
    let rbits = mach::received_disposition_pub(bits & 0x1f);
    let lbits = (bits >> 8) & 0x1f;
    // Account for the complete frame before moving rights or deallocating
    // OOL pages. A small port descriptor can carry a large VM snapshot.
    let mut rights = Vec::new();
    let mut right_bytes = 0usize;
    let mut add_right = |at: usize, name: u32, disp: u32| -> Option<()> {
        let entry = mach::with(|s| {
            let Some(p) = s.ports.get(&name) else {
                return Some(None);
            };
            if p.entry.is_some() && !matches!(disp, 17 | 19) {
                return None;
            }
            if matches!(p.kind, Kind::Remote {conn: c, ..} if c == conn) {
                Some(None) // going back to its owner
            } else {
                // A live alias requires transferring its backing object.
                // Reject it before moving any rights over the byte transport.
                match &p.entry {
                    Some(entry) => Some(Some((entry.protection, entry.copy_bytes()?.clone()))),
                    None => Some(None),
                }
            }
        })?;
        right_bytes += 11 + entry.as_ref().map_or(0, |(_, bytes)| 8 + bytes.len());
        if at + right_bytes >= MAX_FRAME {
            return None;
        }
        rights.push((at, name, disp, entry));
        Some(())
    };
    let mut deallocate = Vec::new();
    let mut out = Vec::with_capacity(m.len().min(MAX_FRAME));
    out.push(moved as u8);
    out.extend(peer.to_le_bytes());
    out.extend(rbits.to_le_bytes());
    out.extend(id.to_le_bytes());
    add_right(out.len(), if lbits == 0 { 0 } else { local }, lbits)?;
    let complex = bits & 0x8000_0000 != 0 && m.len() >= 28;
    let count = if complex {
        u32::from_le_bytes(m[24..28].try_into().ok()?) as usize
    } else {
        0
    };
    out.extend((count as u32).to_le_bytes());
    let mut o = if complex { 28 } else { 24 };
    for _ in 0..count {
        let d = m.get(o..o + 12)?;
        let ty = d[11];
        out.push(ty);
        match ty {
            0 => {
                let name = u32::from_le_bytes(d[0..4].try_into().ok()?);
                add_right(out.len(), name, d[10] as u32)?;
                o += 12;
            }
            1 | 3 => {
                let d = m.get(o..o + 16)?;
                let addr = u64::from_le_bytes(d[0..8].try_into().ok()?);
                let dealloc = d[8] != 0;
                let size = u32::from_le_bytes(d[12..16].try_into().ok()?) as usize;
                out.extend((size as u32).to_le_bytes());
                if out.len() + size >= MAX_FRAME {
                    return None;
                }
                if size > 0 {
                    out.extend_from_slice(super::rd_bytes(addr, size));
                    if dealloc {
                        deallocate.push((addr, size));
                    }
                }
                o += 16;
            }
            2 => {
                let d = m.get(o..o + 16)?;
                let addr = u64::from_le_bytes(d[0..8].try_into().ok()?);
                let disp = d[10] as u32;
                let n = u32::from_le_bytes(d[12..16].try_into().ok()?) as usize;
                out.extend((n as u32).to_le_bytes());
                for k in 0..n {
                    let name = super::rd32(addr + 4 * k as u64);
                    add_right(out.len(), name, disp)?;
                }
                o += 16;
            }
            _ => return None,
        }
    }
    let body = m.get(o..).unwrap_or(&[]);
    out.extend((body.len() as u32).to_le_bytes());
    if out.len() + body.len() + right_bytes >= MAX_FRAME {
        return None;
    }
    let mut wire = Vec::with_capacity(out.len() + body.len() + right_bytes);
    let mut last = 0;
    for (at, name, disp, entry) in rights {
        wire.extend_from_slice(&out[last..at]);
        encode_right(&mut wire, conn, name, disp, entry.as_ref());
        last = at;
    }
    wire.extend_from_slice(&out[last..]);
    wire.extend_from_slice(body);
    for (addr, size) in deallocate {
        let _ = super::mem::unmap(
            addr & !0xfff,
            super::mem::round_up(size as u64 + (addr & 0xfff), 0x1000),
        );
    }
    Some(wire)
}

/// Build the received form of a message that came from the peer: (our
/// destination port, message).
fn decode_msg(conn: u32, p: &[u8]) -> Option<(u32, Vec<u8>)> {
    let mut r = Rd { b: p, o: 0 };
    let moved = r.u8()? != 0;
    let peer = r.u32()?;
    let rbits = r.u32()?;
    let id = r.u32()?;
    // Install the captured pages only once the entire frame is decoded.
    let mut entries = Vec::new();
    let dest = decode_right(
        conn,
        &WireRight {
            entry: None,
            tag: if moved { R_YOURS_MOVED } else { R_YOURS },
            n: peer,
            disp: 0,
            sdisp: 0,
            moved: 0,
        },
        &mut entries,
    );
    let lw = read_right(&mut r)?;
    let ldisp = lw.disp;
    let reply = decode_right(conn, &lw, &mut entries);
    let count = r.u32()? as usize;
    let mut descs = Vec::new();
    for _ in 0..count {
        let ty = r.u8()?;
        match ty {
            0 => {
                let w = read_right(&mut r)?;
                let name = decode_right(conn, &w, &mut entries);
                let mut d = vec![0u8; 12];
                d[0..4].copy_from_slice(&name.to_le_bytes());
                d[10] = w.disp;
                d[11] = 0;
                descs.push(d);
            }
            1 | 3 => {
                let data = r.bytes()?;
                let mut d = vec![0u8; 16];
                if !data.is_empty() {
                    let a = super::mem::map_anon(
                        None,
                        super::mem::round_up(data.len() as u64, super::mem::PAGE),
                        3,
                        super::mem::PAGE,
                        super::kstats::TAG_OOL,
                    )
                    .ok()?;
                    super::wr_bytes(a, data);
                    d[0..8].copy_from_slice(&a.to_le_bytes());
                }
                d[9] = 1; // MACH_MSG_VIRTUAL_COPY
                d[11] = ty;
                d[12..16].copy_from_slice(&(data.len() as u32).to_le_bytes());
                descs.push(d);
            }
            2 => {
                let n = r.u32()? as usize;
                let mut names = Vec::with_capacity(n);
                let mut disp = 17;
                for _ in 0..n {
                    let w = read_right(&mut r)?;
                    disp = w.disp;
                    names.push(decode_right(conn, &w, &mut entries));
                }
                let mut d = vec![0u8; 16];
                if n > 0 {
                    let a = super::mem::map_anon(
                        None,
                        super::mem::round_up(4 * n as u64, super::mem::PAGE),
                        3,
                        super::mem::PAGE,
                        super::kstats::TAG_OOL,
                    )
                    .ok()?;
                    for (k, x) in names.iter().enumerate() {
                        super::wr32(a + 4 * k as u64, *x);
                    }
                    d[0..8].copy_from_slice(&a.to_le_bytes());
                }
                d[9] = 1;
                d[10] = disp;
                d[11] = 2;
                d[12..16].copy_from_slice(&(n as u32).to_le_bytes());
                descs.push(d);
            }
            _ => return None,
        }
    }
    let body = r.bytes()?;
    for (name, protection, bytes) in entries {
        let entry = super::mem::MemoryEntry::from_copy(bytes.into(), protection);
        mach::with(|s| {
            if let Some(p) = s.ports.get_mut(&name) {
                p.entry = Some(entry);
            }
        });
    }
    let mut m = vec![0u8; 24];
    let lbits = if reply == 0 { 0 } else { ldisp as u32 };
    let mut bits = lbits | (rbits << 8);
    if count > 0 {
        bits |= 0x8000_0000;
        m.extend((count as u32).to_le_bytes());
        for d in &descs {
            m.extend_from_slice(d);
        }
    }
    m.extend_from_slice(body);
    let len = m.len() as u32;
    m[0..4].copy_from_slice(&bits.to_le_bytes());
    m[4..8].copy_from_slice(&len.to_le_bytes());
    m[8..12].copy_from_slice(&reply.to_le_bytes());
    m[12..16].copy_from_slice(&dest.to_le_bytes());
    m[20..24].copy_from_slice(&id.to_le_bytes());
    Some((dest, m))
}

/// mach_msg to a proxy: send it over its connection.
pub fn forward(conn: u32, peer: u32, moved: bool, name: u32, m: &[u8]) -> u32 {
    let Some(p) = encode_msg(conn, peer, moved, m) else {
        release_after();
        return 0x1000_0007; // MACH_SEND_INVALID_HEADER
    };
    if !send_encoded(conn, &p) {
        crate::trace!("bridge: send to {name:#x} on closed connection {conn}");
        return mach::MACH_SEND_INVALID_DEST;
    }
    flush_pending();
    0
}

/// Send an encoded message, then release the proxies it used up.
fn send_encoded(conn: u32, p: &[u8]) -> bool {
    let sent = conn_send(conn, F_MSG, p);
    release_after();
    sent
}

fn release_after() {
    let after = AFTER.with(|a| std::mem::take(&mut *a.borrow_mut()));
    for (px, kind) in after {
        proxy_released(px, kind);
    }
}

/// Forward what was queued on ports whose receive right moved.
fn flush_pending() {
    let pending: Vec<_> = std::mem::take(&mut *PENDING.lock().unwrap());
    for (conn, old, msgs) in pending {
        for q in msgs {
            // q is in received form; re-address it as a send to the moved port
            let mut s = q.clone();
            let bits = u32::from_le_bytes(s[0..4].try_into().unwrap());
            let (reply, lbits) = (
                u32::from_le_bytes(s[8..12].try_into().unwrap()),
                bits & 0x1f,
            );
            // sender form: remote = dest (as a send), local = reply
            let nbits = (bits & 0x8000_0000) | 17 | (lbits << 8);
            s[0..4].copy_from_slice(&nbits.to_le_bytes());
            s[8..12].copy_from_slice(&old.to_le_bytes());
            s[12..16].copy_from_slice(&reply.to_le_bytes());
            match encode_msg(conn, old, true, &s) {
                Some(p) => {
                    send_encoded(conn, &p);
                }
                None => release_after(),
            }
        }
    }
}

// ---- connections ----

/// Start serving a connected socket. Returns its id.
pub fn attach(fd: u64) -> u32 {
    let id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    with(|s| {
        s.conns.insert(
            id,
            Conn {
                fd,
                wlock: std::sync::Arc::new(Mutex::new(())),
                proxy_for: HashMap::new(),
                moved_in: HashMap::new(),
                moved_in_rev: HashMap::new(),
                got: HashMap::new(),
                alive: true,
            },
        )
    });
    id
}

/// The reader loop of a connection (run on its own host thread).
pub fn serve(conn: u32, sender: Option<[u32; 8]>, on_hello: impl Fn(&str) -> Option<u32>) {
    let fd = with(|s| s.conns.get(&conn).map(|c| c.fd));
    let Some(fd) = fd else { return };
    let sender = sender.map(std::sync::Arc::new);
    while let Some((ty, p)) = read_frame(fd) {
        match ty {
            F_HELLO => {
                let name = String::from_utf8_lossy(&p).into_owned();
                let port = on_hello(&name);
                let mut out = Vec::new();
                match port {
                    Some(port) => encode_right(&mut out, conn, port, 20, None),
                    None => encode_right(&mut out, conn, 0, 20, None),
                }
                crate::trace!("bridge: connection {conn} asks for {name}: port {port:?}");
                conn_send(conn, F_PORT, &out);
            }
            F_MSG => match decode_msg(conn, &p) {
                Some((dest, m)) => deliver(dest, m, sender.clone()),
                None => crate::trace!("bridge: bad message on connection {conn}"),
            },
            F_DEAD if p.len() >= 4 => {
                let n = u32::from_le_bytes(p[0..4].try_into().unwrap());
                let proxy = with(|s| {
                    let c = s.conns.get_mut(&conn)?;
                    let px = c.proxy_for.remove(&n)?;
                    c.got.remove(&px);
                    Some(px)
                });
                if let Some(px) = proxy {
                    died(px);
                } else if matches!(mach::kind_of(n), Some(Kind::Remote { conn: c, moved: true, .. }) if c == conn)
                {
                    // a receive right we moved there, by our own name
                    died(n);
                }
            }
            F_RELEASE if p.len() >= 9 => {
                let n = u32::from_le_bytes(p[1..5].try_into().unwrap());
                let count = u32::from_le_bytes(p[5..9].try_into().unwrap());
                released(conn, p[0] != 0, n, count);
            }
            _ => {}
        }
    }
    closed(conn);
}

fn deliver(dest: u32, m: Vec<u8>, sender: Option<std::sync::Arc<[u32; 8]>>) {
    match mach::kind_of(dest) {
        Some(Kind::Remote { .. } | Kind::MemoryEntry | Kind::DeadName) | None => {
            crate::trace!("bridge: message for {dest:#x} has nowhere to go");
            super::ports::drop_message(&m);
        }
        Some(_) => {
            if let Err(m) = mach::enqueue(dest, m, sender) {
                super::ports::drop_message(&m);
            }
        }
    }
}

/// A proxy's port is gone: it becomes a dead name.
fn died(px: u32) {
    // A named VM object's receive right belongs to the kernel. Losing the
    // connection to its creator leaves this task's entry and send refs alive.
    let retained = mach::with(|s| {
        if let Some(p) = s.ports.get_mut(&px)
            && p.entry.is_some()
        {
            p.kind = Kind::MemoryEntry;
            return true;
        }
        false
    });
    if retained || super::ports::proxy_died(px) {
        return;
    }
    mach::rekind(px, Kind::DeadName);
    let to = with(|s| s.notify.remove(&(px, NOTIFY_DEAD_NAME)));
    if let Some(n) = to {
        notify(n, NOTIFY_DEAD_NAME, px);
    }
}

/// The connection closed: its proxies die, and receive rights that moved
/// here from it lose their (only) senders.
fn closed(conn: u32) {
    let Some(c) = with(|s| s.conns.remove(&conn)) else {
        return;
    };
    let _ = sys::call(nr::CLOSE, [c.fd, 0, 0, 0, 0, 0]);
    crate::trace!(
        "bridge: connection {conn} closed ({} proxies, {} moved ports)",
        c.proxy_for.len(),
        c.moved_in.len()
    );
    for px in c.proxy_for.values() {
        died(*px);
    }
    // the send rights it held to our ports, and to the receive rights it
    // moved here, are gone: that may be the last sender (no-senders)
    let held: Vec<(u32, u32)> = with(|s| {
        s.holders.retain(|_, v| {
            v.retain(|x| *x != conn);
            !v.is_empty()
        });
        let mut v = Vec::new();
        s.exported.retain(|name, m| {
            if let Some(n) = m.remove(&conn) {
                v.push((*name, n));
            }
            !m.is_empty()
        });
        v
    });
    for (name, n) in held {
        if n > 0 {
            super::ports::remote_rights(name, -(n as i32));
        }
    }
    // proxies whose receive right moved there die with it
    let moved_out: Vec<u32> = mach::with(|s| {
        s.ports
            .iter()
            .filter(|(_, p)| matches!(p.kind, Kind::Remote { conn: c2, .. } if c2 == conn))
            .map(|(n, _)| *n)
            .collect()
    });
    for px in moved_out {
        died(px);
    }
}

/// A kernel notification message (mach_dead_name / mach_no_senders): to
/// `to`, a send-once right; `value` is the dead name or the make-send count.
fn notify(to: u32, id: u32, value: u32) {
    let mut m = vec![0u8; 24];
    m.extend([0u8, 0, 0, 0, 1, 0, 0, 0]); // NDR
    m.extend(value.to_le_bytes());
    let len = m.len() as u32;
    m[0..4].copy_from_slice(&(18u32 << 8).to_le_bytes()); // local: PORT_SEND_ONCE
    m[4..8].copy_from_slice(&len.to_le_bytes());
    m[12..16].copy_from_slice(&to.to_le_bytes());
    m[20..24].copy_from_slice(&id.to_le_bytes());
    crate::trace!("bridge: notification {id} to {to:#x} ({value:#x})");
    let _ = mach::enqueue(to, m, None);
}

/// mach_port_request_notification on a proxy: a dead-name request is kept
/// here (ports.rs keeps the rest).
pub fn request_notification(name: u32, msgid: u32, _sync: u32, notify_port: u32) {
    let untracked_proxy = mach::with(|s| {
        s.ports
            .get(&name)
            .is_some_and(|p| matches!(p.kind, Kind::Remote { .. }) && !p.tracked)
    });
    if msgid != NOTIFY_DEAD_NAME || !untracked_proxy {
        return;
    }
    with(|s| {
        if notify_port == 0 {
            s.notify.remove(&(name, msgid));
        } else {
            s.notify.insert((name, msgid), notify_port);
        }
    });
}

/// A port of ours was destroyed: peers holding rights to it are told.
pub fn destroyed(name: u32) {
    let (conns, moved_peer) = with(|s| {
        s.notify.retain(|(p, _), _| *p != name);
        s.exported.remove(&name);
        let conns = s.holders.remove(&name).unwrap_or_default();
        // a receive right that came from a peer: it knows it by its old name
        let mut moved = Vec::new();
        for (id, c) in s.conns.iter_mut() {
            if let Some(old) = c.moved_in_rev.remove(&name) {
                c.moved_in.remove(&old);
                moved.push((*id, old));
            }
            c.moved_in.retain(|_, v| *v != name);
            c.proxy_for.retain(|_, v| *v != name);
        }
        (conns, moved)
    });
    for c in conns {
        conn_send(c, F_DEAD, &name.to_le_bytes());
    }
    for (c, old) in moved_peer {
        // the peer's proxy for it is its old name, which it does not have in
        // proxy_for; it learns through a dead "mine" of that name
        conn_send(c, F_DEAD, &old.to_le_bytes());
    }
}

/// Client side: connect to the daemon broker at `sock`, ask for `service`,
/// and return a proxy for its port.
pub fn connect(sock: &str, service: &str) -> Option<u32> {
    let fd = sys::call(nr::SOCKET, [1, 1 | 0o2000000, 0, 0, 0, 0]).ok()?;
    let mut sa = vec![1u8, 0];
    sa.extend_from_slice(sock.as_bytes());
    sa.push(0);
    if sys::call(
        nr::CONNECT,
        [fd, sa.as_ptr() as u64, sa.len() as u64, 0, 0, 0],
    )
    .is_err()
    {
        let _ = sys::call(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
        return None;
    }
    if !send_frame(fd, F_HELLO, service.as_bytes()) {
        let _ = sys::call(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
        return None;
    }
    let conn = attach(fd);
    let reply = read_frame(fd);
    let port = match reply {
        Some((F_PORT, p)) if p.len() >= 7 && p[0] == R_MINE => {
            let n = u32::from_le_bytes(p[1..5].try_into().unwrap());
            let px = mach::new_port(Kind::Remote {
                conn,
                peer: n,
                moved: false,
            });
            with(|s| {
                if let Some(c) = s.conns.get_mut(&conn) {
                    c.proxy_for.insert(n, px);
                }
            });
            LENIENT.lock().unwrap().push(px);
            Some(px)
        }
        _ => None,
    };
    if port.is_none() {
        closed(conn);
        return None;
    }
    super::thread::spawn_host("bridge", move || serve(conn, None, |_| None));
    port
}
