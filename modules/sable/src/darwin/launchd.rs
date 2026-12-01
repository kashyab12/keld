//! The task's bootstrap port: a launchd stand-in for one simulator process.
//!
//! libxpc talks to launchd over an "XPC pipe": a Mach message whose id is
//! 0x40000000 | routine and whose body is a serialized XPC dictionary
//! ("?cpx", version 5). Every request is logged and recorded (that is the
//! inventory of services a simulator app needs); lookups of services Sable
//! does not provide are answered with an error, as launchd does for an
//! unknown name.

use super::log;
use std::collections::BTreeMap;
use std::sync::Mutex;

const MAGIC: u32 = 0x7870_633f; // "?cpx"

#[derive(Clone, Debug)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Double(f64),
    Str(String),
    Data(Vec<u8>),
    Uuid([u8; 16]),
    Array(Vec<Val>),
    Dict(Vec<(String, Val)>),
    /// A send right; carried in the message's port descriptors, in order.
    Port(u32),
    /// A receive right (XPC mach_recv), moved to the receiver.
    RecvPort(u32),
    Other(u32),
}

fn pad4(n: usize) -> usize {
    (n + 3) & !3
}

struct Rd<'a> {
    b: &'a [u8],
    o: usize,
}

impl Rd<'_> {
    fn u32(&mut self) -> Option<u32> {
        let v = u32::from_le_bytes(self.b.get(self.o..self.o + 4)?.try_into().ok()?);
        self.o += 4;
        Some(v)
    }
    fn u64(&mut self) -> Option<u64> {
        let v = u64::from_le_bytes(self.b.get(self.o..self.o + 8)?.try_into().ok()?);
        self.o += 8;
        Some(v)
    }
    fn cstr(&mut self) -> Option<String> {
        let rest = self.b.get(self.o..)?;
        let n = rest.iter().position(|&c| c == 0)?;
        let s = String::from_utf8_lossy(&rest[..n]).into_owned();
        self.o += pad4(n + 1);
        Some(s)
    }
    fn val(&mut self) -> Option<Val> {
        let ty = self.u32()?;
        Some(match ty {
            0x1000 => Val::Null,
            0x2000 => Val::Bool(self.u32()? != 0),
            0x3000 => Val::Int(self.u64()? as i64),
            0x4000 => Val::UInt(self.u64()?),
            0x5000 => Val::Double(f64::from_bits(self.u64()?)),
            0x7000 => Val::Int(self.u64()? as i64),
            0x8000 => {
                let n = self.u32()? as usize;
                let d = self.b.get(self.o..self.o + n)?.to_vec();
                self.o += pad4(n);
                Val::Data(d)
            }
            0x9000 => {
                let n = self.u32()? as usize;
                let d = self.b.get(self.o..self.o + n)?;
                let s = String::from_utf8_lossy(&d[..n.saturating_sub(1)]).into_owned();
                self.o += pad4(n);
                Val::Str(s)
            }
            0xa000 => {
                let d: [u8; 16] = self.b.get(self.o..self.o + 16)?.try_into().ok()?;
                self.o += 16;
                Val::Uuid(d)
            }
            0xe000 => {
                let _size = self.u32()?;
                let n = self.u32()?;
                Val::Array((0..n).map(|_| self.val()).collect::<Option<_>>()?)
            }
            0xf000 => {
                let _size = self.u32()?;
                let n = self.u32()?;
                let mut v = Vec::new();
                for _ in 0..n {
                    let k = self.cstr()?;
                    v.push((k, self.val()?));
                }
                Val::Dict(v)
            }
            t => Val::Other(t),
        })
    }
}

/// Parse a serialized XPC object (after the Mach header and any descriptors).
pub fn decode(b: &[u8]) -> Option<Val> {
    let mut r = Rd { b, o: 0 };
    if r.u32()? != MAGIC {
        return None;
    }
    let _version = r.u32()?;
    r.val()
}

fn put_val(out: &mut Vec<u8>, v: &Val) {
    let w32 = |o: &mut Vec<u8>, x: u32| o.extend(x.to_le_bytes());
    match v {
        Val::Null => w32(out, 0x1000),
        Val::Bool(b) => {
            w32(out, 0x2000);
            w32(out, *b as u32);
        }
        Val::Int(i) => {
            w32(out, 0x3000);
            out.extend(i.to_le_bytes());
        }
        Val::UInt(u) => {
            w32(out, 0x4000);
            out.extend(u.to_le_bytes());
        }
        Val::Double(d) => {
            w32(out, 0x5000);
            out.extend(d.to_bits().to_le_bytes());
        }
        Val::Str(s) => {
            w32(out, 0x9000);
            w32(out, s.len() as u32 + 1);
            out.extend(s.as_bytes());
            out.push(0);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        Val::Data(d) => {
            w32(out, 0x8000);
            w32(out, d.len() as u32);
            out.extend(d);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        Val::Uuid(u) => {
            w32(out, 0xa000);
            out.extend(u);
        }
        Val::Array(items) => {
            w32(out, 0xe000);
            let mut body = (items.len() as u32).to_le_bytes().to_vec();
            for i in items {
                put_val(&mut body, i);
            }
            w32(out, body.len() as u32);
            out.extend(body);
        }
        Val::Dict(items) => {
            w32(out, 0xf000);
            let mut body = (items.len() as u32).to_le_bytes().to_vec();
            for (k, i) in items {
                body.extend(k.as_bytes());
                body.push(0);
                while !body.len().is_multiple_of(4) {
                    body.push(0);
                }
                put_val(&mut body, i);
            }
            w32(out, body.len() as u32);
            out.extend(body);
        }
        Val::Port(_) => w32(out, 0xd000),
        Val::RecvPort(_) => w32(out, 0x15000),
        Val::Other(_) => w32(out, 0x1000),
    }
}

pub fn encode(v: &Val) -> Vec<u8> {
    let mut out = MAGIC.to_le_bytes().to_vec();
    out.extend(5u32.to_le_bytes());
    put_val(&mut out, v);
    out
}

pub fn get<'a>(d: &'a Val, key: &str) -> Option<&'a Val> {
    match d {
        Val::Dict(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// Service names looked up, with counts (the service inventory).
pub static LOOKUPS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

pub fn printable(b: &[u8]) -> String {
    b.iter()
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                '.'
            }
        })
        .collect()
}

/// launchd's "Could not find specified service".
const ENOSERVICE: i64 = 113;
const ENOTSUP: i64 = 45;

/// Handle one message sent to the bootstrap port. Returns the reply (the
/// caller fills in the header) or None for one-way messages.
pub fn handle(m: &[u8]) -> Option<Vec<u8>> {
    let id = u32::from_le_bytes(m[20..24].try_into().unwrap());
    let bits = u32::from_le_bytes(m[0..4].try_into().unwrap());
    let body_at = if bits & 0x8000_0000 != 0 {
        let n = u32::from_le_bytes(m[24..28].try_into().unwrap()) as usize;
        28 + n * 12
    } else {
        24
    };
    let req = decode(&m[body_at.min(m.len())..]);
    let routine = id & 0xffff;
    let reply_err = |e: i64| Val::Dict(vec![("error".into(), Val::Int(e))]);
    let reply = match (&req, id & 0xf000_0000) {
        (Some(d), 0x4000_0000) => {
            let name = match get(d, "name") {
                Some(Val::Str(s)) => s.clone(),
                _ => String::new(),
            };
            match routine {
                207 | 804 => {
                    // service lookup
                    let first = {
                        let mut l = LOOKUPS.lock().unwrap();
                        let c = l.entry(name.clone()).or_insert(0);
                        *c += 1;
                        *c == 1
                    };
                    match super::services::lookup(&name) {
                        Some(port) => {
                            crate::trace!(
                                "launchd: lookup of service \"{name}\": Sable's port {port:#x}"
                            );
                            Val::Dict(vec![("port".into(), Val::Port(port))])
                        }
                        None => {
                            if first {
                                crate::trace!(
                                    "launchd: lookup of service \"{name}\": not provided"
                                );
                            }
                            reply_err(ENOSERVICE)
                        }
                    }
                }
                // 805: libxpc's check-in of a listener for a MachService (type 6)
                206 | 805 => {
                    // bootstrap_check_in: the guest provides this service
                    let port = super::services::check_in(&name);
                    crate::trace!("launchd: check-in of service \"{name}\": port {port:#x}");
                    Val::Dict(vec![("port".into(), Val::RecvPort(port))])
                }
                _ => {
                    log(&format!(
                        "launchd: unsupported pipe routine {routine} {d:?}"
                    ));
                    reply_err(ENOTSUP)
                }
            }
        }
        // Pipe requests can carry a payload we cannot decode (including
        // libxpc's PID-domain request during dlopen). The sender waits on
        // the reply port even when the routine is unavailable.
        (None, 0x4000_0000) if m[12..16] != [0; 4] => {
            log(&format!(
                "launchd: unsupported XPC pipe payload for routine {routine}"
            ));
            reply_err(ENOTSUP)
        }
        _ => {
            log(&format!(
                "launchd: unrecognized message id {id:#x} [{}]",
                printable(&m[24..m.len().min(300)])
            ));
            return None;
        }
    };
    // (port, disposition as the receiver sees it: 17 send, 16 receive)
    let ports: Vec<(u32, u8)> = match &reply {
        Val::Dict(v) => v
            .iter()
            .filter_map(|(_, x)| match x {
                Val::Port(p) => Some((*p, 17)),
                Val::RecvPort(p) => Some((*p, 16)),
                _ => None,
            })
            .collect(),
        _ => vec![],
    };
    let mut msg = vec![0u8; 24];
    // reply id: the pipe matches replies by reply port; launchd answers with 0x20000000
    msg[20..24].copy_from_slice(&0x2000_0000u32.to_le_bytes());
    if !ports.is_empty() {
        msg[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        msg.extend((ports.len() as u32).to_le_bytes());
        for (p, disposition) in &ports {
            msg.extend(p.to_le_bytes());
            msg.extend([0u8; 4]);
            msg.extend([0u8, 0, *disposition, 0]); // pad2, disposition, MACH_MSG_PORT_DESCRIPTOR
        }
    }
    msg.extend(encode(&reply));
    Some(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_pipe_payload_answers_the_waiting_sender() {
        let mut request = [0u8; 24];
        request[20..24].copy_from_slice(&0x4000_0322u32.to_le_bytes());
        assert!(handle(&request).is_none());
        request[12..16].copy_from_slice(&0x103u32.to_le_bytes());
        let reply = handle(&request).unwrap();
        assert_eq!(&reply[20..24], &0x2000_0000u32.to_le_bytes());
        assert!(matches!(
            get(&decode(&reply[24..]).unwrap(), "error"),
            Some(Val::Int(ENOTSUP))
        ));
    }
}
