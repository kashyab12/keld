//! BSD sockets: Darwin socket calls on Linux sockets. Darwin sockaddrs start
//! with a length byte, AF_INET6 is 30 (Linux 10), SOL_SOCKET is 0xffff (Linux
//! 1) with different option numbers, and MSG_* flags differ.

use super::bsd::errno;
use super::sys::{self, nr};
use super::{Ret, rd32, rd64, wr_bytes, wr32};

const AF_INET6_DARWIN: u16 = 30;
const AF_INET6_LINUX: u16 = 10;

fn family_to_linux(f: u64) -> u64 {
    if f as u16 == AF_INET6_DARWIN {
        AF_INET6_LINUX as u64
    } else {
        f
    }
}

/// Darwin sockaddr (guest memory) -> Linux sockaddr bytes.
fn addr_in(p: u64, len: u64) -> Vec<u8> {
    if p == 0 || len < 2 {
        return Vec::new();
    }
    let b = super::rd_bytes(p, len as usize);
    let fam = b[1] as u16;
    let lfam = if fam == AF_INET6_DARWIN {
        AF_INET6_LINUX
    } else {
        fam
    };
    let mut out = lfam.to_le_bytes().to_vec();
    out.extend_from_slice(&b[2..]);
    if fam == 1 {
        // AF_UNIX: Linux sun_path is 108 bytes; keep the NUL-terminated path
        let path_end = b[2..]
            .iter()
            .position(|&c| c == 0)
            .map_or(b.len(), |i| i + 2);
        out.truncate(path_end);
        out.push(0);
    }
    out
}

/// Linux sockaddr -> Darwin sockaddr into guest (addr, *len).
fn addr_out(lin: &[u8], llen: usize, p: u64, lenp: u64) {
    if p == 0 || lenp == 0 {
        return;
    }
    let cap = rd32(lenp) as usize;
    let lfam = u16::from_le_bytes([lin[0], lin[1]]);
    let fam = if lfam == AF_INET6_LINUX {
        AF_INET6_DARWIN
    } else {
        lfam
    };
    let mut d = vec![0u8; llen.max(2)];
    d[0] = llen.min(255) as u8;
    d[1] = fam as u8;
    d[2..llen].copy_from_slice(&lin[2..llen]);
    if lfam == 1 {
        // AF_UNIX: Darwin sun_path is 104 bytes
        d.truncate(106.min(d.len()));
        d[0] = d.len() as u8;
    }
    let n = d.len().min(cap);
    wr_bytes(p, &d[..n]);
    wr32(lenp, d.len() as u32);
}

fn lx(n: i64, a: [u64; 6]) -> Ret {
    match sys::call(n, a) {
        Ok(v) => Ret::Ok(v),
        Err(e) => Ret::Err(errno(e)),
    }
}

fn msg_flags(f: u64) -> u64 {
    let mut o = f & (0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20); // OOB, PEEK, DONTROUTE, EOR, TRUNC, CTRUNC
    if f & 0x40 != 0 {
        o |= 0x100; // MSG_WAITALL
    }
    if f & 0x80 != 0 {
        o |= 0x40; // MSG_DONTWAIT
    }
    if f & 0x80000 != 0 {
        o |= 0x4000; // MSG_NOSIGNAL
    }
    o | 0x4000 // never raise SIGPIPE in the host process
}

/// (level, option) Darwin -> Linux. None: accept and ignore.
fn sockopt(level: u64, name: u64) -> Option<(u64, u64)> {
    if level == 0xffff {
        let n = match name {
            0x0004 => 2,      // SO_REUSEADDR
            0x0008 => 9,      // SO_KEEPALIVE
            0x0020 => 6,      // SO_BROADCAST
            0x0080 => 13,     // SO_LINGER
            0x0200 => 15,     // SO_REUSEPORT
            0x1001 => 7,      // SO_SNDBUF
            0x1002 => 8,      // SO_RCVBUF
            0x1003 => 19,     // SO_SNDLOWAT
            0x1004 => 18,     // SO_RCVLOWAT
            0x1005 => 21,     // SO_SNDTIMEO
            0x1006 => 20,     // SO_RCVTIMEO
            0x1007 => 4,      // SO_ERROR
            0x1008 => 3,      // SO_TYPE
            _ => return None, // SO_NOSIGPIPE, SO_NOADDRERR, SO_NREAD, ...
        };
        return Some((1, n));
    }
    if level == 41 {
        // IPPROTO_IPV6: IPV6_V6ONLY is 27 on Darwin, 26 on Linux
        return Some((41, if name == 27 { 26 } else { name }));
    }
    Some((level, name))
}

pub fn call(n: u64, a: &[u64; 8]) -> Ret {
    match n {
        // Only the families that mean the same on Linux: Darwin's AF_ROUTE
        // (17) would be AF_PACKET, AF_SYSTEM (32) AF_NFC.
        97 if !matches!(a[0], 1 | 2 | 30) => Ret::Err(47), // EAFNOSUPPORT
        97 => lx(nr::SOCKET, [family_to_linux(a[0]), a[1], a[2], 0, 0, 0]),
        135 => {
            // socketpair(domain, type, protocol, int sv[2])
            lx(
                nr::SOCKETPAIR,
                [family_to_linux(a[0]), a[1], a[2], a[3], 0, 0],
            )
        }
        104 | 98 | 409 => {
            let sa = addr_in(a[1], a[2]);
            let no = if n == 104 { nr::BIND } else { nr::CONNECT };
            let r = lx(no, [a[0], sa.as_ptr() as u64, sa.len() as u64, 0, 0, 0]);
            // EINPROGRESS for non-blocking connect is 36 on Darwin (mapped in errno)
            r
        }
        106 => lx(nr::LISTEN, [a[0], a[1], 0, 0, 0, 0]),
        30 | 404 | 32 | 31 => {
            let mut buf = [0u8; 128];
            let mut len: u32 = 128;
            let no = match n {
                30 | 404 => nr::ACCEPT,
                32 => nr::GETSOCKNAME,
                _ => nr::GETPEERNAME,
            };
            match sys::call(
                no,
                [
                    a[0],
                    buf.as_mut_ptr() as u64,
                    &mut len as *mut u32 as u64,
                    0,
                    0,
                    0,
                ],
            ) {
                Ok(v) => {
                    addr_out(&buf, len as usize, a[1], a[2]);
                    Ret::Ok(v)
                }
                Err(e) => Ret::Err(errno(e)),
            }
        }
        105 => match sockopt(a[1], a[2]) {
            Some((l, o)) => lx(nr::SETSOCKOPT, [a[0], l, o, a[3], a[4], 0]),
            None => Ret::Ok(0),
        },
        118 => match sockopt(a[1], a[2]) {
            Some((l, o)) => lx(nr::GETSOCKOPT, [a[0], l, o, a[3], a[4], 0]),
            None => {
                if a[3] != 0 {
                    wr32(a[3], 0);
                }
                Ret::Ok(0)
            }
        },
        133 | 413 => {
            // sendto(s, buf, len, flags, to, tolen)
            let sa = addr_in(a[4], a[5]);
            let (p, l) = if sa.is_empty() {
                (0, 0)
            } else {
                (sa.as_ptr() as u64, sa.len() as u64)
            };
            lx(nr::SENDTO, [a[0], a[1], a[2], msg_flags(a[3]), p, l])
        }
        29 | 403 => {
            // recvfrom(s, buf, len, flags, from, *fromlen)
            let mut buf = [0u8; 128];
            let mut len: u32 = 128;
            let want = a[4] != 0;
            let r = sys::call(
                nr::RECVFROM,
                [
                    a[0],
                    a[1],
                    a[2],
                    msg_flags(a[3]) & !0x4000,
                    if want { buf.as_mut_ptr() as u64 } else { 0 },
                    if want { &mut len as *mut u32 as u64 } else { 0 },
                ],
            );
            match r {
                Ok(v) => {
                    if want {
                        addr_out(&buf, len as usize, a[4], a[5]);
                    }
                    Ret::Ok(v)
                }
                Err(e) => Ret::Err(errno(e)),
            }
        }
        134 => lx(nr::SHUTDOWN, [a[0], a[1], 0, 0, 0, 0]),
        28 | 402 | 27 | 401 => msg(n, a),
        _ => Ret::Err(78),
    }
}

/// sendmsg/recvmsg: Darwin msghdr (48 bytes, 32-bit lengths) <-> Linux msghdr (56 bytes).
fn msg(n: u64, a: &[u64; 8]) -> Ret {
    let m = a[1];
    let (name, namelen, iov, iovlen, control, controllen) = (
        rd64(m),
        rd32(m + 8),
        rd64(m + 16),
        rd32(m + 24),
        rd64(m + 32),
        rd32(m + 40),
    );
    let send = matches!(n, 28 | 402);
    let mut sa = if send {
        addr_in(name, namelen as u64)
    } else {
        vec![0u8; 128]
    };
    if !send && name == 0 {
        sa.clear();
    }
    // Linux struct msghdr
    let mut h = [0u64; 7];
    h[0] = if sa.is_empty() {
        0
    } else {
        sa.as_mut_ptr() as u64
    };
    h[1] = sa.len() as u64;
    h[2] = iov; // struct iovec is identical (base, len)
    h[3] = iovlen as u64;
    // control messages share the cmsghdr layout except cmsg_len width; pass none
    let _ = (control, controllen);
    h[4] = 0;
    h[5] = 0;
    let flags = msg_flags(a[2]);
    let no = if send { nr::SENDMSG } else { nr::RECVMSG };
    match sys::call(
        no,
        [
            a[0],
            h.as_mut_ptr() as u64,
            if send { flags } else { flags & !0x4000 },
            0,
            0,
            0,
        ],
    ) {
        Ok(v) => {
            if !send {
                if name != 0 {
                    let got = (h[1] & 0xffff_ffff) as usize;
                    if got >= 2 {
                        wr32(m + 8, namelen);
                        addr_out(&sa, got, name, m + 8);
                    } else {
                        wr32(m + 8, 0);
                    }
                }
                wr32(m + 40, 0); // no control data
                wr32(m + 44, (h[6] & 0xffff_ffff) as u32 & 0x30);
            }
            Ret::Ok(v)
        }
        Err(e) => Ret::Err(errno(e)),
    }
}
