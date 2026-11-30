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

/// A Linux AF_UNIX sockaddr (from `addr_in`) naming `path`.
fn is_unix_path(sa: &[u8], path: &str) -> bool {
    sa.len() > 2
        && u16::from_le_bytes([sa[0], sa[1]]) == 1
        && sa[2..].split(|&c| c == 0).next() == Some(path.as_bytes())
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
    if level == 6 {
        // IPPROTO_TCP: Darwin's numbers past TCP_MAXSEG differ
        let n = match name {
            0x01 => 1,        // TCP_NODELAY
            0x02 => 2,        // TCP_MAXSEG
            0x10 => 4,        // TCP_KEEPALIVE -> TCP_KEEPIDLE
            0x101 => 5,       // TCP_KEEPINTVL
            0x102 => 6,       // TCP_KEEPCNT
            0x201 => 25,      // TCP_NOTSENT_LOWAT
            _ => return None, // TCP_NOPUSH, TCP_CONNECTIONTIMEOUT, TCP_FASTOPEN, ...
        };
        return Some((6, n));
    }
    if level == 0 {
        // IPPROTO_IP
        let n = match name {
            3 => 1,              // IP_TOS
            4 => 2,              // IP_TTL
            24 => 12,            // IP_RECVTTL
            27 => 13,            // IP_RECVTOS
            26 => 8,             // IP_PKTINFO
            9..=12 => name + 23, // IP_MULTICAST_IF/TTL/LOOP, IP_ADD_MEMBERSHIP -> 32..35
            13 => 36,            // IP_DROP_MEMBERSHIP
            _ => return None,    // IP_BOUND_IF (the route already picks it), IP_DONTFRAG, ...
        };
        return Some((0, n));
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
        // PF_ROUTE: answered by Sable (net.rs)
        97 if a[0] == 17 => match super::net::route_socket() {
            Ok(fd) => Ret::Ok(fd),
            Err(e) => Ret::Err(errno(e)),
        },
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
            if n != 104 && is_unix_path(&sa, super::net::DNSSD_PATH) {
                // mDNSResponder: answered by Sable (net.rs)
                return match super::net::dnssd_connect(a[0]) {
                    Ok(()) => Ret::Ok(0),
                    Err(e) => Ret::Err(errno(e)),
                };
            }
            if n != 104 && super::net::egress_refused(&sa) {
                return Ret::Err(65); // EHOSTUNREACH
            }
            let no = if n == 104 { nr::BIND } else { nr::CONNECT };
            // EINPROGRESS for non-blocking connect is 36 on Darwin (mapped in errno)
            lx(no, [a[0], sa.as_ptr() as u64, sa.len() as u64, 0, 0, 0])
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
        // TCP_CONNECTION_INFO, TCP_INFO: from Linux's tcp_info
        118 if a[1] == 6 && matches!(a[2], 0x106 | 0x200) => tcp_info(a[0], a[2], a[3], a[4]),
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
            if let Some(r) = super::net::route_write(a[0], a[1], a[2]) {
                return match r {
                    Ok(v) => Ret::Ok(v),
                    Err(e) => Ret::Err(e),
                };
            }
            let sa = addr_in(a[4], a[5]);
            if super::net::egress_refused(&sa) {
                return Ret::Err(65); // EHOSTUNREACH
            }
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

/// Linux tcp_info of a socket (None: not TCP).
fn linux_tcp_info(fd: u64) -> Option<[u8; 232]> {
    let mut b = [0u8; 232];
    let mut len: u32 = 232;
    sys::call(
        nr::GETSOCKOPT,
        [
            fd,
            6,
            11,
            b.as_mut_ptr() as u64,
            &mut len as *mut u32 as u64,
            0,
        ],
    )
    .ok()?;
    Some(b)
}

/// Linux TCP state -> Darwin (tcp_fsm.h).
fn tcp_state(l: u8) -> u8 {
    match l {
        1 => 4,  // ESTABLISHED
        2 => 2,  // SYN_SENT
        3 => 3,  // SYN_RECEIVED
        4 => 6,  // FIN_WAIT_1
        5 => 9,  // FIN_WAIT_2
        6 => 10, // TIME_WAIT
        8 => 5,  // CLOSE_WAIT
        9 => 8,  // LAST_ACK
        10 => 1, // LISTEN
        11 => 7, // CLOSING
        _ => 0,  // CLOSED
    }
}

/// getsockopt(IPPROTO_TCP, TCP_CONNECTION_INFO | TCP_INFO): Darwin's
/// tcp_connection_info (112 bytes) or the head of its tcp_info.
fn tcp_info(fd: u64, name: u64, optval: u64, optlenp: u64) -> Ret {
    let Some(l) = linux_tcp_info(fd) else {
        return Ret::Err(42); // ENOPROTOOPT: not a TCP socket
    };
    let u32_at = |o: usize| u32::from_le_bytes(l[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(l[o..o + 8].try_into().unwrap());
    let (snd_ws, rcv_ws) = (l[6] & 0xf, l[6] >> 4);
    let mss = u32_at(16);
    let cwnd = u32_at(80).saturating_mul(mss);
    let ms = |us: u32| us / 1000;
    let mut d = vec![0u8; if name == 0x106 { 112 } else { 408 }];
    let put32 = |d: &mut Vec<u8>, o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let put64 = |d: &mut Vec<u8>, o: usize, v: u64| d[o..o + 8].copy_from_slice(&v.to_le_bytes());
    if name == 0x106 {
        d[0] = tcp_state(l[0]);
        d[1] = snd_ws;
        d[2] = rcv_ws;
        put32(&mut d, 4, l[5] as u32 & 0xf); // options: TIMESTAMPS SACK WSCALE ECN
        put32(&mut d, 12, ms(u32_at(8))); // rto
        put32(&mut d, 16, mss);
        put32(&mut d, 20, u32_at(76)); // snd_ssthresh
        put32(&mut d, 24, cwnd);
        put32(&mut d, 36, u32_at(96)); // rcv_space as the receive window
        put32(&mut d, 40, ms(u32_at(68))); // rttcur
        put32(&mut d, 44, ms(u32_at(68))); // srtt
        put32(&mut d, 48, ms(u32_at(72))); // rttvar
        put64(&mut d, 56, u32_at(136) as u64); // txpackets (segs_out)
        put64(&mut d, 64, u64_at(200)); // txbytes (bytes_sent)
        put64(&mut d, 72, u64_at(208)); // txretransmitbytes
        put64(&mut d, 80, u32_at(140) as u64); // rxpackets (segs_in)
        put64(&mut d, 88, u64_at(128)); // rxbytes (bytes_received)
    } else {
        d[0] = tcp_state(l[0]);
        d[1] = l[5] & 0xf;
        d[2] = snd_ws;
        d[3] = rcv_ws;
        put32(&mut d, 8, ms(u32_at(8))); // rto
        put32(&mut d, 12, mss); // snd_mss
        put32(&mut d, 16, u32_at(20)); // rcv_mss
        put32(&mut d, 20, ms(u32_at(68))); // rttcur
        put32(&mut d, 24, ms(u32_at(68))); // srtt
        put32(&mut d, 28, ms(u32_at(72))); // rttvar
        put32(&mut d, 36, u32_at(76)); // snd_ssthresh
        put32(&mut d, 40, cwnd);
        put32(&mut d, 44, u32_at(96)); // rcv_space
    }
    if optlenp == 0 {
        return Ret::Err(22);
    }
    let n = (rd32(optlenp) as usize).min(d.len());
    if optval != 0 {
        wr_bytes(optval, &d[..n]);
    }
    wr32(optlenp, n as u32);
    Ret::Ok(0)
}

/// EVFILT_SOCK: the NOTE_* states a socket is in now.
pub fn sock_events(fd: u64) -> u32 {
    // POLLIN | POLLOUT | POLLRDHUP
    let mut p = [fd as i32, 0x1 | 0x4 | 0x2000, 0i32];
    let ts = [0i64, 0];
    let r = unsafe {
        sys::raw(
            nr::PPOLL,
            [p.as_mut_ptr() as u64, 1, ts.as_ptr() as u64, 0, 8, 0],
        )
    };
    let rev = if r > 0 { (p[1] >> 16) as u16 as u32 } else { 0 };
    let mut ev = 0;
    let connected = match linux_tcp_info(fd) {
        Some(l) => matches!(l[0], 1 | 4 | 5 | 8 | 9 | 11), // past SYN, before CLOSE
        None => {
            let mut sa = [0u8; 128];
            let mut len: u32 = 128;
            sys::call(
                nr::GETPEERNAME,
                [
                    fd,
                    sa.as_mut_ptr() as u64,
                    &mut len as *mut u32 as u64,
                    0,
                    0,
                    0,
                ],
            )
            .is_ok()
        }
    };
    if connected {
        ev |= 0x800; // NOTE_CONNECTED
    }
    if rev & 0x2000 != 0 {
        ev |= 0x2; // NOTE_READCLOSED
    }
    if rev & 0x10 != 0 {
        ev |= 0x4 | 0x1000; // NOTE_WRITECLOSED | NOTE_DISCONNECTED
    }
    if rev & 0x8 != 0 {
        ev |= 0x1 | 0x1000; // NOTE_CONNRESET | NOTE_DISCONNECTED
    }
    ev
}

/// Darwin control messages (guest memory) -> Linux: SCM_RIGHTS only.
fn cmsgs_to_linux(p: u64, len: usize) -> Vec<u8> {
    let mut out = Vec::new();
    if p == 0 || len < 12 {
        return out;
    }
    let b = super::rd_bytes(p, len).to_vec();
    let mut o = 0;
    while o + 12 <= b.len() {
        let l = u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
        let level = i32::from_le_bytes(b[o + 4..o + 8].try_into().unwrap());
        let ty = i32::from_le_bytes(b[o + 8..o + 12].try_into().unwrap());
        if l < 12 || o + l > b.len() {
            break;
        }
        if level == 0xffff && ty == 1 {
            let data = &b[o + 12..o + l];
            out.extend_from_slice(&((16 + data.len()) as u64).to_le_bytes());
            out.extend_from_slice(&1i32.to_le_bytes());
            out.extend_from_slice(&1i32.to_le_bytes());
            out.extend_from_slice(data);
            out.resize((out.len() + 7) & !7, 0);
        }
        o += (l + 3) & !3;
    }
    out
}

/// Linux control messages -> Darwin into guest (p, cap): (bytes written,
/// truncated). SCM_RIGHTS only.
fn cmsgs_from_linux(b: &[u8], p: u64, cap: usize) -> (usize, bool) {
    let mut out = Vec::new();
    let mut o = 0;
    while o + 16 <= b.len() {
        let l = u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) as usize;
        let level = i32::from_le_bytes(b[o + 8..o + 12].try_into().unwrap());
        let ty = i32::from_le_bytes(b[o + 12..o + 16].try_into().unwrap());
        if l < 16 || o + l > b.len() {
            break;
        }
        if level == 1 && ty == 1 {
            let data = &b[o + 16..o + l];
            out.extend_from_slice(&((12 + data.len()) as u32).to_le_bytes());
            out.extend_from_slice(&0xffffi32.to_le_bytes());
            out.extend_from_slice(&1i32.to_le_bytes());
            out.extend_from_slice(data);
            out.resize((out.len() + 3) & !3, 0);
        }
        o += (l + 7) & !7;
    }
    let n = out.len().min(cap);
    if p != 0 && n > 0 {
        wr_bytes(p, &out[..n]);
    }
    (n, n < out.len())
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
    if send && super::net::egress_refused(&sa) {
        return Ret::Err(65); // EHOSTUNREACH
    }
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
    // Control messages: SCM_RIGHTS crosses (cmsghdr headers differ: Darwin
    // 12 bytes with a 32-bit length, 4-byte aligned; Linux 16, 8-aligned).
    let mut ctl = if send {
        cmsgs_to_linux(control, controllen as usize)
    } else if control != 0 && controllen > 0 {
        vec![0u8; controllen as usize * 2 + 64]
    } else {
        Vec::new()
    };
    h[4] = if ctl.is_empty() {
        0
    } else {
        ctl.as_mut_ptr() as u64
    };
    h[5] = ctl.len() as u64;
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
                let got = (h[5] as usize).min(ctl.len());
                let (n, cut) = cmsgs_from_linux(&ctl[..got], control, controllen as usize);
                wr32(m + 40, n as u32);
                wr32(
                    m + 44,
                    ((h[6] & 0xffff_ffff) as u32 & 0x30) | if cut { 0x20 } else { 0 },
                );
            }
            Ret::Ok(v)
        }
        Err(e) => Ret::Err(errno(e)),
    }
}
