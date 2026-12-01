//! The network as Darwin code asks about it, answered from Linux:
//!
//! - interface lists: `sysctl {CTL_NET, PF_ROUTE, 0, af, NET_RT_IFLIST[2], ifindex}`,
//!   which libc's `getifaddrs` and `if_nametoindex` read;
//! - routing sockets: `socket(PF_ROUTE, SOCK_RAW, ...)` answering `RTM_GET`,
//!   which Network.framework's simulator path evaluator asks for the interface
//!   a destination is routed through (no answer: every connection waits);
//! - the mDNSResponder socket (`/var/run/mDNSResponder`), which libinfo's
//!   `getaddrinfo` and Network.framework resolve names through. On a Mac the
//!   Simulator reaches the host's mDNSResponder; here Sable answers its client
//!   protocol itself and looks names up with its own small DNS client.
//!
//! The interfaces, routes, name servers and hosts file are read once, before
//! the sandbox closes /etc and the interface ioctls (`snapshot`), inside the
//! network namespace when there is one. Darwin names: `lo` is `lo0`, the
//! interface of the default route `en0`, the others `en1`, `en2`, ...
//! Interface indexes are Linux's.

use super::sys::{self, nr};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Iface {
    pub index: u32,
    /// Darwin name (lo0, en0, ...)
    pub name: String,
    pub linux: String,
    /// Darwin IFF_* flags
    pub flags: u32,
    pub mtu: u32,
    pub mac: Option<[u8; 6]>,
    pub v4: Vec<(Ipv4Addr, Ipv4Addr, Option<Ipv4Addr>)>,
    pub v6: Vec<(Ipv6Addr, u8)>,
}

impl Iface {
    fn loopback(&self) -> bool {
        self.flags & 0x8 != 0
    }
}

#[derive(Clone, Debug)]
struct Route {
    dst: IpAddr,
    plen: u8,
    gw: Option<IpAddr>,
    linux: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub ifaces: Vec<Iface>,
    routes: Vec<Route>,
    servers: Vec<IpAddr>,
    search: Vec<String>,
    hosts: Vec<(String, IpAddr)>,
}

static SNAP: Mutex<Option<Snapshot>> = Mutex::new(None);

/// Read interfaces, routes, resolv.conf and hosts; call before confinement.
pub fn snapshot() {
    let s = read_snapshot();
    crate::trace!(
        "net: {} interfaces ({}), {} routes, name servers {:?}",
        s.ifaces.len(),
        s.ifaces
            .iter()
            .map(|i| format!("{}={}#{}", i.name, i.linux, i.index))
            .collect::<Vec<_>>()
            .join(" "),
        s.routes.len(),
        s.servers
    );
    *SNAP.lock().unwrap() = Some(s);
}

fn snap() -> Snapshot {
    let mut g = SNAP.lock().unwrap();
    if g.is_none() {
        // not taken before confinement (sable run): what /proc still shows
        *g = Some(read_snapshot());
    }
    g.clone().unwrap()
}

fn read_snapshot() -> Snapshot {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let routes = parse_routes(&read("/proc/net/route"), &read("/proc/net/ipv6_route"));
    let default_if = routes
        .iter()
        .find(|r| r.plen == 0 && r.dst.is_ipv4())
        .or_else(|| routes.iter().find(|r| r.plen == 0))
        .map(|r| r.linux.clone());
    let mut ifaces = read_ifaces(&read("/proc/net/dev"), &read("/proc/net/if_inet6"));
    // Darwin names: lo0, en0 (default route), en1...
    ifaces.sort_by_key(|i| i.index);
    let mut next = 1;
    for i in ifaces.iter_mut() {
        i.name = if i.loopback() {
            "lo0".into()
        } else if Some(&i.linux) == default_if.as_ref() {
            "en0".into()
        } else {
            next += 1;
            format!("en{}", next - 1)
        };
    }
    let (servers, search) = parse_resolv(&read("/etc/resolv.conf"));
    Snapshot {
        ifaces,
        routes,
        servers,
        search,
        hosts: parse_hosts(&read("/etc/hosts")),
    }
}

fn parse_routes(v4: &str, v6: &str) -> Vec<Route> {
    let mut out = Vec::new();
    // Iface Destination Gateway Flags RefCnt Use Metric Mask ... (hex, little-endian)
    for l in v4.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 8 {
            continue;
        }
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or(0);
        let flags = hex(f[3]);
        if flags & 1 == 0 {
            continue; // not RTF_UP
        }
        let ip = |v: u32| Ipv4Addr::from(v.to_le_bytes());
        let gw = hex(f[2]);
        out.push(Route {
            dst: IpAddr::V4(ip(hex(f[1]))),
            plen: hex(f[7]).count_ones() as u8,
            gw: (gw != 0).then(|| IpAddr::V4(ip(gw))),
            linux: f[0].into(),
        });
    }
    // dst plen src splen gw metric refcnt use flags iface
    for l in v6.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let flags = u32::from_str_radix(f[8], 16).unwrap_or(0);
        if flags & 0x200 != 0 || flags & 1 == 0 || f[9] == "lo" {
            continue; // RTF_REJECT, down, or the loopback table entries
        }
        let (Some(dst), Some(gw)) = (hex16(f[0]), hex16(f[4])) else {
            continue;
        };
        out.push(Route {
            dst: IpAddr::V6(dst),
            plen: u8::from_str_radix(f[1], 16).unwrap_or(128),
            gw: (!gw.is_unspecified()).then_some(IpAddr::V6(gw)),
            linux: f[9].into(),
        });
    }
    out
}

fn hex16(s: &str) -> Option<Ipv6Addr> {
    if s.len() != 32 {
        return None;
    }
    let mut b = [0u8; 16];
    for (i, o) in b.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(Ipv6Addr::from(b))
}

/// The interfaces /proc/net/dev lists, with their IPv4 addresses, flags, MTU
/// and link address from the SIOCGIF* ioctls (before confinement only) and
/// their IPv6 addresses from /proc/net/if_inet6.
fn read_ifaces(dev: &str, inet6: &str) -> Vec<Iface> {
    let s = sys::call(nr::SOCKET, [2, 2 | 0o2000000, 0, 0, 0, 0]).ok();
    let mut out = Vec::new();
    for l in dev.lines().skip(2) {
        let Some((name, _)) = l.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || name.len() > 15 {
            continue;
        }
        let mut i = Iface {
            index: 0,
            name: String::new(),
            linux: name.into(),
            flags: 0,
            mtu: 1500,
            mac: None,
            v4: Vec::new(),
            v6: Vec::new(),
        };
        if let Some(fd) = s {
            let q = |req: u64| -> Option<[u8; 40]> {
                let mut ifr = [0u8; 40];
                ifr[..name.len()].copy_from_slice(name.as_bytes());
                sys::call(nr::IOCTL, [fd, req, ifr.as_mut_ptr() as u64, 0, 0, 0]).ok()?;
                Some(ifr)
            };
            let int_at = |r: &[u8; 40]| u32::from_le_bytes(r[16..20].try_into().unwrap());
            let v4_at = |r: &[u8; 40]| Ipv4Addr::new(r[20], r[21], r[22], r[23]);
            if let Some(r) = q(0x8933) {
                i.index = int_at(&r); // SIOCGIFINDEX
            }
            if let Some(r) = q(0x8913) {
                i.flags = darwin_flags(int_at(&r) & 0xffff); // SIOCGIFFLAGS
            }
            if let Some(r) = q(0x8921) {
                i.mtu = int_at(&r); // SIOCGIFMTU
            }
            if let Some(r) = q(0x8927) {
                // SIOCGIFHWADDR: sa_family 1 (ARPHRD_ETHER)
                if u16::from_le_bytes([r[16], r[17]]) == 1 {
                    i.mac = Some(r[18..24].try_into().unwrap());
                }
            }
            if let Some(a) = q(0x8915).map(|r| v4_at(&r)) {
                // SIOCGIFADDR
                let mask = q(0x891b).map_or(Ipv4Addr::new(255, 0, 0, 0), |r| v4_at(&r));
                let brd = if i.flags & 0x2 != 0 {
                    q(0x8919).map(|r| v4_at(&r))
                } else {
                    None
                };
                i.v4.push((a, mask, brd));
            }
        }
        if i.index == 0 {
            i.index = std::fs::read_to_string(format!("/sys/class/net/{name}/ifindex"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
        }
        if i.flags == 0 && name == "lo" {
            i.flags = 0x1 | 0x8 | 0x40 | 0x8000;
        }
        out.push(i);
    }
    if let Some(fd) = s {
        let _ = sys::call(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
    }
    // addr ifindex plen scope flags name
    for l in inet6.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 6 {
            continue;
        }
        let (Some(a), Ok(plen)) = (hex16(f[0]), u8::from_str_radix(f[2], 16)) else {
            continue;
        };
        if let Some(i) = out.iter_mut().find(|i| i.linux == f[5]) {
            i.v6.push((a, plen));
        }
    }
    out.retain(|i| i.index != 0);
    out
}

/// Linux IFF_* -> Darwin: the low ten bits agree; MULTICAST moves from
/// 0x1000 to 0x8000, and Darwin's Ethernet interfaces are SIMPLEX (0x800).
fn darwin_flags(l: u32) -> u32 {
    let mut d = l & 0x3ff;
    if l & 0x1000 != 0 {
        d |= 0x8000;
    }
    if l & 0x8 == 0 {
        d |= 0x800;
    }
    d
}

fn parse_resolv(s: &str) -> (Vec<IpAddr>, Vec<String>) {
    let mut servers = Vec::new();
    let mut search = Vec::new();
    for l in s.lines() {
        let mut f = l.split_whitespace();
        match f.next() {
            Some("nameserver") => {
                if let Some(a) = f.next().and_then(|a| a.split('%').next()?.parse().ok()) {
                    servers.push(a);
                }
            }
            Some("search") | Some("domain") => {
                search = f.map(|d| d.trim_end_matches('.').to_string()).collect();
            }
            _ => {}
        }
    }
    (servers, search)
}

fn parse_hosts(s: &str) -> Vec<(String, IpAddr)> {
    let mut out = Vec::new();
    for l in s.lines() {
        let l = l.split('#').next().unwrap_or("");
        let mut f = l.split_whitespace();
        let Some(a) = f.next().and_then(|a| a.parse::<IpAddr>().ok()) else {
            continue;
        };
        for n in f {
            out.push((n.to_ascii_lowercase(), a));
        }
    }
    // localhost is both loopbacks, as in the Mac's hosts file (some Linux
    // ones name ::1 only ip6-localhost)
    for a in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        if !out.iter().any(|(n, x)| n == "localhost" && *x == a) {
            out.push(("localhost".into(), a));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Egress under SABLE_NETWORK=on
//
// The app reaches the internet, but not the host's private side: link-local
// (cloud metadata 169.254.169.254, fd00:ec2::254 is ULA), RFC 1918, CGNAT,
// IPv6 ULA, loopback (sabled listens there), 0/8 and multicast. The name
// servers of the resolv.conf snapshot stay reachable on port 53 (a VPC
// resolver is private). This is Sable's own check in the Darwin socket
// layer: it stops honest apps and request-forgery bugs, not native code
// that calls connect() itself (docs/security.md, docs/deploy.md).

fn egress_filtered() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("SABLE_NETWORK").as_deref() == Ok("on"))
}

/// Whether an address is on the host's private side (see above).
pub fn private_destination(ip: IpAddr) -> bool {
    let v4 = |a: Ipv4Addr| {
        let o = a.octets();
        o[0] == 0
            || o[0] == 10
            || o[0] == 127
            || (o[0] == 100 && (o[1] & 0xc0) == 64)
            || (o[0] == 169 && o[1] == 254)
            || (o[0] == 172 && (o[1] & 0xf0) == 16)
            || (o[0] == 192 && o[1] == 168)
            || o[0] >= 224
    };
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() {
                return v4(m);
            }
            let segments = a.segments();
            // Only the well-known /96 specifies the embedded IPv4 layout here.
            if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let bytes = a.octets();
                return v4(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]));
            }
            let s0 = segments[0];
            a.is_loopback()
                || a.is_unspecified()
                || segments[..3] == [0x64, 0xff9b, 1] // local-use translation (RFC 8215)
                || (s0 & 0xffc0) == 0xfe80 // link-local
                || (s0 & 0xfe00) == 0xfc00 // ULA
                || (s0 & 0xff00) == 0xff00 // multicast
        }
    }
}

fn configured_nameserver(ip: IpAddr, servers: &[IpAddr]) -> bool {
    let ip = ip.to_canonical();
    servers.iter().any(|server| server.to_canonical() == ip)
}

const MAX_LOGGED_REFUSALS: usize = 64;

// None after the first unlogged destination. Further refusals need no lookup.
fn refusal_message(seen: &mut Option<Vec<IpAddr>>, ip: IpAddr, port: u16) -> Option<String> {
    let addresses = seen.as_mut()?;
    let ip = ip.to_canonical();
    if addresses.contains(&ip) {
        return None;
    }
    if addresses.len() == MAX_LOGGED_REFUSALS {
        *seen = None;
        return Some("network: further refusals not logged".into());
    }
    addresses.push(ip);
    Some(format!(
        "network: refused {ip} port {port}: a private or link-local address (SABLE_NETWORK=on; =open allows it)"
    ))
}

/// A Linux sockaddr the app sends to or connects to: true when
/// SABLE_NETWORK=on refuses it (the caller answers EHOSTUNREACH).
pub fn egress_refused(sa: &[u8]) -> bool {
    if !egress_filtered() || sa.len() < 8 {
        return false;
    }
    let fam = u16::from_le_bytes([sa[0], sa[1]]);
    let port = u16::from_be_bytes([sa[2], sa[3]]);
    let ip = match fam {
        2 => IpAddr::V4(Ipv4Addr::new(sa[4], sa[5], sa[6], sa[7])),
        10 if sa.len() >= 24 => {
            let b: [u8; 16] = sa[8..24].try_into().unwrap();
            IpAddr::V6(Ipv6Addr::from(b))
        }
        _ => return false,
    };
    if !private_destination(ip) {
        return false;
    }
    if port == 53 && configured_nameserver(ip, &snap().servers) {
        return false;
    }
    static SEEN: Mutex<Option<Vec<IpAddr>>> = Mutex::new(Some(Vec::new()));
    let mut seen = SEEN.lock().unwrap();
    if let Some(message) = refusal_message(&mut seen, ip, port) {
        super::log(&message);
    }
    true
}

// ---------------------------------------------------------------------------
// Darwin socket addresses and routing messages

const AF_INET: u8 = 2;
const AF_INET6: u8 = 30;
const AF_LINK: u8 = 18;
const RTM_VERSION: u8 = 5;

fn roundup(n: usize) -> usize {
    if n == 0 { 4 } else { (n + 3) & !3 }
}

fn push_sa(out: &mut Vec<u8>, sa: &[u8]) {
    out.extend_from_slice(sa);
    out.resize(out.len() + roundup(sa.len()) - sa.len(), 0);
}

fn sa_ip(a: IpAddr) -> Vec<u8> {
    match a {
        IpAddr::V4(v) => {
            let mut s = vec![16, AF_INET, 0, 0];
            s.extend_from_slice(&v.octets());
            s.extend_from_slice(&[0; 8]);
            s
        }
        IpAddr::V6(v) => {
            let mut s = vec![28, AF_INET6, 0, 0, 0, 0, 0, 0];
            s.extend_from_slice(&v.octets());
            s.extend_from_slice(&[0; 4]);
            s
        }
    }
}

fn mask_of(v6: bool, plen: u8) -> IpAddr {
    if v6 {
        let m = if plen == 0 {
            0
        } else {
            u128::MAX << (128 - plen.min(128) as u32)
        };
        IpAddr::V6(Ipv6Addr::from(m))
    } else {
        let m = if plen == 0 {
            0
        } else {
            u32::MAX << (32 - plen.min(32) as u32)
        };
        IpAddr::V4(Ipv4Addr::from(m))
    }
}

/// struct sockaddr_dl: len, AF_LINK, index, type, nlen, alen, slen, data.
fn sa_dl(i: &Iface) -> Vec<u8> {
    let alen = if i.mac.is_some() { 6 } else { 0 };
    let mut s = vec![
        0,
        AF_LINK,
        i.index as u8,
        (i.index >> 8) as u8,
        if i.loopback() { 0x18 } else { 6 }, // IFT_LOOP, IFT_ETHER
        i.name.len() as u8,
        alen,
        0,
    ];
    s.extend_from_slice(i.name.as_bytes());
    if let Some(m) = i.mac {
        s.extend_from_slice(&m);
    }
    s.resize(s.len().max(20), 0);
    s[0] = s.len() as u8;
    s
}

fn put16(v: &mut [u8], o: usize, x: u16) {
    v[o..o + 2].copy_from_slice(&x.to_le_bytes());
}
fn put32(v: &mut [u8], o: usize, x: u32) {
    v[o..o + 4].copy_from_slice(&x.to_le_bytes());
}
fn get16(v: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([v[o], v[o + 1]])
}
fn get32(v: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(v[o..o + 4].try_into().unwrap())
}

/// `sysctl {CTL_NET, PF_ROUTE, 0, af, what, arg}`: NET_RT_IFLIST (3) and
/// NET_RT_IFLIST2 (6), the interface list getifaddrs reads; None for the
/// rest (route dumps).
pub fn route_sysctl(mib: &[u32]) -> Option<Vec<u8>> {
    if mib.len() < 6 || mib[0] != 4 || mib[1] != 17 {
        return None;
    }
    let (af, what, only) = (mib[3], mib[4], mib[5]);
    if what != 3 && what != 6 {
        return None;
    }
    let two = what == 6;
    let s = snap();
    let mut out = Vec::new();
    for i in s.ifaces.iter().filter(|i| only == 0 || i.index == only) {
        // if_msghdr (112) / if_msghdr2 (160)
        let hl = if two { 160 } else { 112 };
        let mut m = vec![0u8; hl];
        m[2] = RTM_VERSION;
        m[3] = if two { 0x12 } else { 0x0e }; // RTM_IFINFO2 / RTM_IFINFO
        put32(&mut m, 4, 0x10); // RTA_IFP
        put32(&mut m, 8, i.flags);
        put16(&mut m, 12, i.index as u16);
        let d = if two { 32 } else { 16 }; // if_data / if_data64
        m[d] = if i.loopback() { 0x18 } else { 6 }; // ifi_type
        m[d + 3] = if i.mac.is_some() { 6 } else { 0 }; // ifi_addrlen
        m[d + 4] = if i.loopback() { 0 } else { 14 }; // ifi_hdrlen
        put32(&mut m, d + 8, i.mtu);
        if two {
            put32(&mut m, 16, 0); // ifm_snd_len
            put32(&mut m, 20, 512); // ifm_snd_maxlen
            // ifi_baudrate (u64 at d + 16)
            m[d + 16..d + 24].copy_from_slice(&10_000_000_000u64.to_le_bytes());
        } else {
            put32(&mut m, d + 16, 1_000_000_000); // ifi_baudrate
        }
        push_sa(&mut m, &sa_dl(i));
        let len = m.len() as u16;
        put16(&mut m, 0, len);
        out.extend_from_slice(&m);
        let addrs =
            i.v4.iter()
                .filter(|_| af == 0 || af == AF_INET as u32)
                .map(|&(a, mask, brd)| (IpAddr::V4(a), IpAddr::V4(mask), brd.map(IpAddr::V4)))
                .chain(
                    i.v6.iter()
                        .filter(|_| af == 0 || af == AF_INET6 as u32)
                        .map(|&(a, plen)| (IpAddr::V6(a), mask_of(true, plen), None)),
                );
        for (a, mask, brd) in addrs {
            // ifa_msghdr (20): NETMASK, IFA, BRD
            let mut m = vec![0u8; 20];
            m[2] = RTM_VERSION;
            m[3] = 0x0c; // RTM_NEWADDR
            put32(&mut m, 4, 0x4 | 0x20 | if brd.is_some() { 0x80 } else { 0 });
            put32(&mut m, 8, i.flags);
            put16(&mut m, 12, i.index as u16);
            push_sa(&mut m, &sa_ip(mask));
            push_sa(&mut m, &sa_ip(a));
            if let Some(b) = brd {
                push_sa(&mut m, &sa_ip(b));
            }
            let len = m.len() as u16;
            put16(&mut m, 0, len);
            out.extend_from_slice(&m);
        }
    }
    Some(out)
}

fn in_prefix(a: IpAddr, net: IpAddr, plen: u8) -> bool {
    match (a, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let m = if plen == 0 {
                0
            } else {
                u32::MAX << (32 - plen.min(32) as u32)
            };
            u32::from(a) & m == u32::from(n) & m
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let m = if plen == 0 {
                0
            } else {
                u128::MAX << (128 - plen.min(128) as u32)
            };
            u128::from(a) & m == u128::from(n) & m
        }
        _ => false,
    }
}

/// The interface (and route) a destination goes through: loopback
/// addresses through lo0, the rest by longest prefix.
fn route_to(s: &Snapshot, dst: IpAddr) -> Option<(Iface, Option<Route>)> {
    if dst.is_loopback() {
        return s
            .ifaces
            .iter()
            .find(|i| i.loopback())
            .map(|i| (i.clone(), None));
    }
    let r = s
        .routes
        .iter()
        .filter(|r| in_prefix(dst, r.dst, r.plen))
        .max_by_key(|r| r.plen)?;
    let i = s.ifaces.iter().find(|i| i.linux == r.linux)?;
    Some((i.clone(), Some(r.clone())))
}

/// Parse the sockaddr at `o` in a routing message: (address, its length).
fn sa_parse(m: &[u8], o: usize) -> Option<(Option<IpAddr>, usize)> {
    let len = *m.get(o)? as usize;
    let fam = *m.get(o + 1)?;
    let ip = match fam {
        AF_INET if len >= 8 && o + 8 <= m.len() => Some(IpAddr::V4(Ipv4Addr::new(
            m[o + 4],
            m[o + 5],
            m[o + 6],
            m[o + 7],
        ))),
        AF_INET6 if len >= 24 && o + 24 <= m.len() => {
            let b: [u8; 16] = m[o + 8..o + 24].try_into().ok()?;
            Some(IpAddr::V6(Ipv6Addr::from(b)))
        }
        _ => None,
    };
    Some((ip, roundup(len)))
}

/// One routing-socket request -> its reply (RTM_GET only; the rest are
/// refused with EPERM, as for an unprivileged process).
fn route_reply(req: &[u8]) -> Vec<u8> {
    if req.len() < 92 {
        return Vec::new();
    }
    let mut hdr = req[..92].to_vec();
    // RTM_GET, RTM_GET_SILENT, RTM_GET2
    if !matches!(req[3], 0x04 | 0x11 | 0x14) {
        put32(&mut hdr, 24, 1); // rtm_errno EPERM
        return hdr;
    }
    let addrs = get32(req, 12);
    let dst = if addrs & 1 != 0 {
        sa_parse(req, 92).and_then(|(a, _)| a)
    } else {
        None
    };
    let s = snap();
    let found = dst.and_then(|d| route_to(&s, d).map(|r| (d, r)));
    if get32(&hdr, 16) == 0 {
        put32(&mut hdr, 16, unsafe { sys::getpid() } as u32);
    }
    hdr[2] = RTM_VERSION;
    hdr[3] = 4; // the reply to any of them is an RTM_GET
    let Some((d, (i, r))) = found else {
        put32(&mut hdr, 24, 3); // ESRCH: no route
        put32(&mut hdr, 12, addrs & 1);
        let mut out = hdr;
        if let Some(d) = dst {
            push_sa(&mut out, &sa_ip(d));
        }
        let len = out.len() as u16;
        put16(&mut out, 0, len);
        return out;
    };
    let v6 = d.is_ipv6();
    let gw = r.as_ref().and_then(|r| r.gw);
    put16(&mut hdr, 4, i.index as u16);
    // RTF_UP | RTF_DONE | RTF_GATEWAY | RTF_STATIC
    put32(
        &mut hdr,
        8,
        0x1 | 0x40 | 0x800 | if gw.is_some() { 0x2 } else { 0 },
    );
    put32(&mut hdr, 12, 0x1 | 0x2 | 0x4 | 0x10 | 0x20); // DST GATEWAY NETMASK IFP IFA
    put32(&mut hdr, 24, 0);
    let mut out = hdr;
    let (rdst, plen) = r
        .as_ref()
        .map_or((d, if v6 { 128 } else { 32 }), |r| (r.dst, r.plen));
    push_sa(&mut out, &sa_ip(rdst));
    match gw {
        Some(g) => push_sa(&mut out, &sa_ip(g)),
        None => push_sa(&mut out, &sa_dl(&i)),
    }
    push_sa(&mut out, &sa_ip(mask_of(v6, plen)));
    push_sa(&mut out, &sa_dl(&i));
    let ifa = if v6 {
        i.v6.iter()
            .find(|(a, _)| a.segments()[0] & 0xffc0 != 0xfe80)
            .or(i.v6.first())
            .map(|&(a, _)| IpAddr::V6(a))
    } else {
        i.v4.first().map(|&(a, _, _)| IpAddr::V4(a))
    };
    push_sa(
        &mut out,
        &sa_ip(ifa.unwrap_or(if v6 {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        })),
    );
    let len = out.len() as u16;
    put16(&mut out, 0, len);
    out
}

fn socketpair(ty: u64) -> Result<(u64, u64), i32> {
    let mut sv = [0i32; 2];
    // AF_UNIX, ty | SOCK_CLOEXEC
    sys::call(
        nr::SOCKETPAIR,
        [1, ty | 0o2000000, 0, sv.as_mut_ptr() as u64, 0, 0],
    )?;
    Ok((sv[0] as u64, sv[1] as u64))
}

fn close(fd: u64) {
    let _ = sys::call(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
}

fn send(fd: u64, b: &[u8]) -> bool {
    let mut off = 0;
    while off < b.len() {
        // MSG_NOSIGNAL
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

/// Routing sockets: guest descriptor -> the other end of its socketpair.
static ROUTE_FDS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static ANY_ROUTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `socket(PF_ROUTE, SOCK_RAW, ...)`: one end of a datagram socketpair. As
/// in XNU, a request's reply is queued during the `write` itself
/// (`route_write`), so a non-blocking read right after it finds it.
pub fn route_socket() -> Result<u64, i32> {
    let (g, h) = socketpair(2)?; // SOCK_DGRAM keeps message boundaries
    ROUTE_FDS.lock().unwrap().push((g, h));
    ANY_ROUTE.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(g)
}

/// write/send on a routing socket: answer it. None for other descriptors.
pub fn route_write(fd: u64, buf: u64, len: u64) -> Option<Result<u64, i32>> {
    if !ANY_ROUTE.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let h = ROUTE_FDS.lock().unwrap().iter().find(|e| e.0 == fd)?.1;
    let req = super::rd_bytes(buf, len.min(2048) as usize).to_vec();
    let reply = route_reply(&req);
    crate::trace!(
        "route: request type {} -> {} bytes, ifindex {} errno {}",
        req.get(3).copied().unwrap_or(0),
        reply.len(),
        if reply.len() >= 8 {
            get16(&reply, 4)
        } else {
            0
        },
        if reply.len() >= 28 {
            get32(&reply, 24)
        } else {
            0
        }
    );
    if reply.is_empty() {
        return Some(Err(22)); // EINVAL: shorter than a header
    }
    let err = get32(&reply, 24);
    send(h, &reply);
    // XNU fails the write too when the request fails (ESRCH, EPERM)
    Some(if err != 0 { Err(err as i32) } else { Ok(len) })
}

/// close() of a routing socket: drop the other end.
pub fn route_close(fd: u64) {
    if !ANY_ROUTE.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut v = ROUTE_FDS.lock().unwrap();
    if let Some(i) = v.iter().position(|e| e.0 == fd) {
        close(v.remove(i).1);
    }
}

// ---------------------------------------------------------------------------
// DNS: Sable's own stub resolver (UDP, TCP when truncated)

#[derive(Debug)]
enum Lookup {
    Found(Vec<(u16, Vec<u8>, u32)>),
    NoData,
    NoName,
    Failed,
}

fn dns_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut q = vec![
        (id >> 8) as u8,
        id as u8,
        0x01, // RD
        0x00,
        0,
        1,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    for label in name.trim_end_matches('.').split('.') {
        q.push(label.len().min(63) as u8);
        q.extend_from_slice(&label.as_bytes()[..label.len().min(63)]);
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&[0, 1]);
    q
}

fn skip_name(m: &[u8], mut o: usize) -> Option<usize> {
    loop {
        let l = *m.get(o)? as usize;
        if l == 0 {
            return Some(o + 1);
        }
        if l & 0xc0 == 0xc0 {
            return Some(o + 2);
        }
        o += 1 + l;
    }
}

/// (truncated, outcome)
fn dns_parse(m: &[u8], id: u16, qtype: u16) -> Option<(bool, Lookup)> {
    if m.len() < 12 || u16::from_be_bytes([m[0], m[1]]) != id || m[2] & 0x80 == 0 {
        return None;
    }
    let tc = m[2] & 0x02 != 0;
    let rcode = m[3] & 0x0f;
    if rcode == 3 {
        return Some((tc, Lookup::NoName));
    }
    if rcode != 0 {
        return Some((tc, Lookup::Failed));
    }
    let qd = u16::from_be_bytes([m[4], m[5]]) as usize;
    let an = u16::from_be_bytes([m[6], m[7]]) as usize;
    let mut o = 12;
    for _ in 0..qd {
        o = skip_name(m, o)? + 4;
    }
    let mut found = Vec::new();
    for _ in 0..an {
        o = skip_name(m, o)?;
        let h = m.get(o..o + 10)?;
        let ty = u16::from_be_bytes([h[0], h[1]]);
        let ttl = u32::from_be_bytes([h[4], h[5], h[6], h[7]]);
        let rl = u16::from_be_bytes([h[8], h[9]]) as usize;
        let rd = m.get(o + 10..o + 10 + rl)?;
        if ty == qtype {
            found.push((ty, rd.to_vec(), ttl));
        }
        o += 10 + rl;
    }
    Some((
        tc,
        if found.is_empty() {
            Lookup::NoData
        } else {
            Lookup::Found(found)
        },
    ))
}

fn ask(server: IpAddr, name: &str, qtype: u16) -> Lookup {
    use std::io::{Read, Write};
    let mut idb = [0u8; 2];
    unsafe { sys::getentropy(idb.as_mut_ptr().cast(), 2) };
    let id = u16::from_le_bytes(idb);
    let q = dns_query(id, name, qtype);
    let bind: std::net::SocketAddr = if server.is_ipv4() {
        "0.0.0.0:0".parse().unwrap()
    } else {
        "[::]:0".parse().unwrap()
    };
    let to = std::net::SocketAddr::new(server, 53);
    let mut truncated = false;
    if let Ok(u) = std::net::UdpSocket::bind(bind) {
        let _ = u.set_read_timeout(Some(Duration::from_millis(1500)));
        if u.connect(to).is_ok() {
            for _ in 0..2 {
                if u.send(&q).is_err() {
                    break;
                }
                let mut buf = [0u8; 1500];
                let deadline = std::time::Instant::now() + Duration::from_millis(1500);
                while std::time::Instant::now() < deadline {
                    let Ok(n) = u.recv(&mut buf) else { break };
                    if let Some((tc, r)) = dns_parse(&buf[..n], id, qtype) {
                        if !tc {
                            return r;
                        }
                        truncated = true;
                        break;
                    }
                }
                if truncated {
                    break;
                }
            }
        }
    }
    if !truncated {
        return Lookup::Failed;
    }
    let Ok(mut t) = std::net::TcpStream::connect_timeout(&to, Duration::from_secs(2)) else {
        return Lookup::Failed;
    };
    let _ = t.set_read_timeout(Some(Duration::from_secs(3)));
    let mut framed = (q.len() as u16).to_be_bytes().to_vec();
    framed.extend_from_slice(&q);
    let mut lb = [0u8; 2];
    if t.write_all(&framed).is_err() || t.read_exact(&mut lb).is_err() {
        return Lookup::Failed;
    }
    let mut buf = vec![0u8; u16::from_be_bytes(lb) as usize];
    if t.read_exact(&mut buf).is_err() {
        return Lookup::Failed;
    }
    dns_parse(&buf, id, qtype).map_or(Lookup::Failed, |(_, r)| r)
}

/// Look `name` up: the hosts file, then each name server (with the search
/// domains for single-label names).
fn lookup(name: &str, qtype: u16) -> Lookup {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    let s = snap();
    let from_hosts: Vec<_> = s
        .hosts
        .iter()
        .filter(|(n, _)| *n == name)
        .filter_map(|(_, a)| match (a, qtype) {
            (IpAddr::V4(v), 1) => Some((1, v.octets().to_vec(), 3600)),
            (IpAddr::V6(v), 28) => Some((28, v.octets().to_vec(), 3600)),
            _ => None,
        })
        .collect();
    if s.hosts.iter().any(|(n, _)| *n == name) {
        return if from_hosts.is_empty() {
            Lookup::NoData
        } else {
            Lookup::Found(from_hosts)
        };
    }
    if let Ok(ip) = name.parse::<IpAddr>() {
        return match (ip, qtype) {
            (IpAddr::V4(v), 1) => Lookup::Found(vec![(1, v.octets().to_vec(), 0)]),
            (IpAddr::V6(v), 28) => Lookup::Found(vec![(28, v.octets().to_vec(), 0)]),
            _ => Lookup::NoData,
        };
    }
    if crate::confine::network() == crate::confine::Network::Off {
        return Lookup::Failed;
    }
    let mut names = Vec::new();
    if !name.contains('.') {
        names.extend(s.search.iter().map(|d| format!("{name}.{d}")));
    }
    names.push(name.clone());
    let mut last = Lookup::Failed;
    for n in &names {
        for &server in &s.servers {
            match ask(server, n, qtype) {
                Lookup::Failed => continue,
                r @ Lookup::Found(_) => return r,
                r => {
                    last = r;
                    break;
                }
            }
        }
    }
    last
}

// ---------------------------------------------------------------------------
// The mDNSResponder client protocol (DNS-SD over a Unix stream socket)
//
// Every message is a 28-byte header -- version (1), data length, flags, op
// (big-endian u32s), an 8-byte client context echoed back verbatim, a
// register index -- and the data. Requests answered here: a shared
// connection (1), query (8), getaddrinfo (15), cancel (63). A request first
// gets a 4-byte error code back (on the separate socket the client passes
// with SCM_RIGHTS for requests on a shared connection), then its replies.

pub const DNSSD_PATH: &str = "/var/run/mDNSResponder";

const OP_CONNECTION: u32 = 1;
const OP_QUERY: u32 = 8;
const OP_GETPROPERTY: u32 = 13;
const OP_ADDRINFO: u32 = 15;
const OP_CANCEL: u32 = 63;
const OP_QUERY_REPLY: u32 = 68;
const OP_GETPROPERTY_REPLY: u32 = 70;
const OP_ADDRINFO_REPLY: u32 = 72;

const IPC_NOREPLY: u32 = 1;
const IPC_NOERRSD: u32 = 4;

const ERR_NO_SUCH_NAME: i32 = -65538;
const ERR_UNSUPPORTED: i32 = -65544;
const ERR_NO_SUCH_RECORD: i32 = -65554;

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
}

/// Read exactly `buf.len()` bytes; SCM_RIGHTS descriptors that come along
/// are pushed to `fds`. False at end of stream.
fn read_exact_fds(fd: u64, buf: &mut [u8], fds: &mut Vec<u64>) -> bool {
    let mut off = 0;
    while off < buf.len() {
        let mut iov = [buf[off..].as_mut_ptr() as u64, (buf.len() - off) as u64];
        let mut ctl = [0u64; 8];
        // Linux msghdr: name, namelen, iov, iovlen, control, controllen, flags
        let mut h = [0u64; 7];
        h[2] = iov.as_mut_ptr() as u64;
        h[3] = 1;
        h[4] = ctl.as_mut_ptr() as u64;
        h[5] = 64;
        let n = match sys::call(
            nr::RECVMSG,
            [fd, h.as_mut_ptr() as u64, 0x4000_0000, 0, 0, 0],
        ) {
            Ok(n) => n as usize,
            Err(4) => continue,
            Err(_) => return false,
        };
        // cmsghdr: len (u64), level, type, data
        let cl = h[5] as usize;
        let cb: &[u8] =
            unsafe { std::slice::from_raw_parts(ctl.as_ptr() as *const u8, cl.min(64)) };
        let mut o = 0;
        while o + 16 <= cb.len() {
            let len = u64::from_le_bytes(cb[o..o + 8].try_into().unwrap()) as usize;
            let (level, ty) = (get32(cb, o + 8), get32(cb, o + 12));
            if len < 16 {
                break;
            }
            if level == 1 && ty == 1 {
                for k in (o + 16..(o + len).min(cb.len())).step_by(4) {
                    fds.push(get32(cb, k) as u64);
                }
            }
            o += (len + 7) & !7;
        }
        if n == 0 {
            return false;
        }
        off += n;
    }
    true
}

fn reply_hdr(op: u32, ctx: &[u8], data_len: usize) -> Vec<u8> {
    let mut h = Vec::with_capacity(28 + data_len);
    h.extend_from_slice(&1u32.to_be_bytes());
    h.extend_from_slice(&(data_len as u32).to_be_bytes());
    h.extend_from_slice(&0u32.to_be_bytes());
    h.extend_from_slice(&op.to_be_bytes());
    h.extend_from_slice(ctx);
    h.extend_from_slice(&0u32.to_be_bytes());
    h
}

fn cstr(d: &[u8], o: &mut usize) -> String {
    let end = d[*o..]
        .iter()
        .position(|&c| c == 0)
        .map_or(d.len(), |p| *o + p);
    let s = String::from_utf8_lossy(&d[*o..end]).into_owned();
    *o = (end + 1).min(d.len());
    s
}

/// The replies to a query (rrtype given) or getaddrinfo (both families as
/// asked): one message per record, MoreComing on all but the last, and an
/// error reply when there is none.
/// A name answered without the network: the hosts file, or a literal
/// address. SuppressUnusable leaves those alone, as mDNSResponder does.
fn local_name(name: &str) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    n.parse::<IpAddr>().is_ok() || snap().hosts.iter().any(|(h, _)| *h == n)
}

/// Whether this host has a route for the family of `rrtype` (A, AAAA): an
/// address on a non-loopback interface and a default route of that family.
fn usable(rrtype: u16) -> bool {
    let s = snap();
    let v6 = rrtype == 28;
    let addr = s.ifaces.iter().filter(|i| !i.loopback()).any(|i| {
        if v6 {
            i.v6.iter().any(|(a, _)| a.segments()[0] & 0xffc0 != 0xfe80)
        } else {
            !i.v4.is_empty()
        }
    });
    addr && s
        .routes
        .iter()
        .any(|r| r.plen == 0 && r.dst.is_ipv6() == v6)
}

fn answer(op: u32, ctx: &[u8], name: &str, rrtypes: &[u16], suppress: bool) -> Vec<u8> {
    let reply_op = if op == OP_QUERY {
        OP_QUERY_REPLY
    } else {
        OP_ADDRINFO_REPLY
    };
    let mut recs: Vec<(i32, u16, Vec<u8>, u32)> = Vec::new();
    for &t in rrtypes {
        if suppress && !usable(t) && !local_name(name) {
            // kDNSServiceFlagsSuppressUnusable: no addresses of a family
            // this host cannot reach
            recs.push((ERR_NO_SUCH_RECORD, t, Vec::new(), 0));
            continue;
        }
        match lookup(name, t) {
            Lookup::Found(v) => recs.extend(v.into_iter().map(|(ty, rd, ttl)| (0, ty, rd, ttl))),
            Lookup::NoName => recs.push((ERR_NO_SUCH_NAME, t, Vec::new(), 0)),
            Lookup::NoData | Lookup::Failed => recs.push((ERR_NO_SUCH_RECORD, t, Vec::new(), 0)),
        }
    }
    crate::trace!(
        "dnssd: {} {name} {rrtypes:?} -> {:?}",
        if op == OP_QUERY { "query" } else { "addrinfo" },
        recs.iter()
            .map(|r| (r.0, r.1, r.2.len()))
            .collect::<Vec<_>>()
    );
    let full = format!("{}.", name.trim_end_matches('.'));
    let mut out = Vec::new();
    let n = recs.len();
    for (k, (err, ty, rd, ttl)) in recs.into_iter().enumerate() {
        let mut d = Vec::new();
        let mut flags = if err == 0 { 0x2u32 } else { 0 }; // kDNSServiceFlagsAdd
        if k + 1 < n {
            flags |= 0x1; // kDNSServiceFlagsMoreComing
        }
        d.extend_from_slice(&flags.to_be_bytes());
        d.extend_from_slice(&0u32.to_be_bytes()); // interface index
        d.extend_from_slice(&err.to_be_bytes());
        d.extend_from_slice(full.as_bytes());
        d.push(0);
        d.extend_from_slice(&ty.to_be_bytes());
        d.extend_from_slice(&1u16.to_be_bytes()); // class IN
        d.extend_from_slice(&(rd.len() as u16).to_be_bytes());
        d.extend_from_slice(&rd);
        d.extend_from_slice(&ttl.to_be_bytes());
        out.extend(reply_hdr(reply_op, ctx, d.len()));
        out.extend(d);
    }
    out
}

fn serve_dnssd(sock: u64) {
    let mut shared = false;
    let mut fds = Vec::new();
    loop {
        let mut h = [0u8; 28];
        if !read_exact_fds(sock, &mut h, &mut fds) {
            break;
        }
        let (ver, len, flags, op) = (be32(&h, 0), be32(&h, 4), be32(&h, 8), be32(&h, 12));
        let ctx = h[16..24].to_vec();
        if ver != 1 || len > 65536 {
            crate::trace!("dnssd: bad header version {ver} length {len}");
            break;
        }
        let mut d = vec![0u8; len as usize];
        if !read_exact_fds(sock, &mut d, &mut fds) {
            break;
        }
        crate::trace!(
            "dnssd: op {op} flags {flags:#x} {} bytes, {} fds",
            len,
            fds.len()
        );
        // A request on a shared connection brings its own error socket
        // (one byte with SCM_RIGHTS after the request) unless NOERRSD.
        let mut errsd = None;
        let mut o = 0;
        if shared && op != OP_CONNECTION && op != OP_CANCEL && flags & IPC_NOERRSD == 0 {
            // the data then starts with the error socket's path: empty for
            // a Unix socket, which comes as a descriptor instead
            cstr(&d, &mut o);
            if fds.is_empty() {
                let mut one = [0u8; 1];
                read_exact_fds(sock, &mut one, &mut fds);
            }
            errsd = fds.pop();
        }
        let status = |code: i32| {
            let fd = errsd.unwrap_or(sock);
            send(fd, &code.to_be_bytes())
        };
        let base = o;
        let ok = match op {
            OP_CONNECTION => {
                shared = true;
                status(0)
            }
            OP_QUERY if d.len() >= base + 9 => {
                let qflags = be32(&d, base);
                o += 8; // flags, interface index
                let name = cstr(&d, &mut o);
                let rrtype = if o + 2 <= d.len() {
                    u16::from_be_bytes([d[o], d[o + 1]])
                } else {
                    1
                };
                status(0)
                    && send(
                        sock,
                        &answer(op, &ctx, &name, &[rrtype], qflags & 0x8000 != 0),
                    )
            }
            OP_ADDRINFO if d.len() >= base + 13 => {
                // flags, interface index, protocol (1 IPv4, 2 IPv6, 0 both), hostname
                let proto = be32(&d, base + 8);
                o = base + 12;
                let name = cstr(&d, &mut o);
                let types: &[u16] = match proto & 3 {
                    1 => &[1],
                    2 => &[28],
                    _ => &[1, 28],
                };
                status(0) && send(sock, &answer(op, &ctx, &name, types, proto & 3 == 0))
            }
            OP_GETPROPERTY => {
                // DaemonVersion: a version number this protocol fits
                let mut p = Vec::new();
                p.extend_from_slice(&4u32.to_be_bytes());
                p.extend_from_slice(&2_000_000u32.to_be_bytes());
                let mut r = reply_hdr(OP_GETPROPERTY_REPLY, &ctx, p.len());
                r.extend(p);
                send(sock, &r)
            }
            OP_CANCEL => true,
            _ => {
                crate::trace!("dnssd: unsupported op {op}");
                flags & IPC_NOREPLY != 0 || status(ERR_UNSUPPORTED)
            }
        };
        if let Some(fd) = errsd {
            close(fd);
        }
        if !ok {
            break;
        }
    }
    for fd in fds {
        close(fd);
    }
    close(sock);
}

/// `connect(fd, "/var/run/mDNSResponder")`: put one end of a stream
/// socketpair in place of the guest's socket and answer the other end.
pub fn dnssd_connect(fd: u64) -> Result<(), i32> {
    let fl = sys::call(nr::FCNTL, [fd, 3, 0, 0, 0, 0])?; // F_GETFL
    let fdfl = sys::call(nr::FCNTL, [fd, 1, 0, 0, 0, 0])?; // F_GETFD
    let (g, h) = socketpair(1)?;
    let dup = sys::call(
        nr::DUP3,
        [g, fd, if fdfl & 1 != 0 { 0o2000000 } else { 0 }, 0, 0, 0],
    );
    close(g);
    if let Err(e) = dup {
        close(h);
        return Err(e);
    }
    let _ = sys::call(nr::FCNTL, [fd, 4, fl, 0, 0, 0]); // F_SETFL (O_NONBLOCK)
    super::thread::spawn_host("dnssd", move || serve_dnssd(h));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_parse_and_match() {
        let v4 = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                  ens5\t00000000\t01101FAC\t0003\t0\t0\t0\t00000000\n\
                  ens5\t00101FAC\t00000000\t0001\t0\t0\t0\t00F0FFFF\n";
        let r = parse_routes(v4, "");
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].gw, Some("172.31.16.1".parse().unwrap()));
        assert_eq!(r[1].plen, 20);
        assert!(in_prefix("172.31.20.9".parse().unwrap(), r[1].dst, 20));
        assert!(!in_prefix("10.0.0.1".parse().unwrap(), r[1].dst, 20));
    }

    #[test]
    fn private_destinations() {
        for a in [
            "169.254.169.254",
            "10.0.0.2",
            "172.16.5.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "127.0.0.1",
            "0.1.2.3",
            "224.0.0.1",
            "::1",
            "fe80::1",
            "fd00:ec2::254",
            "ff02::1",
            "::ffff:10.1.2.3",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b::a00:2",
            "64:ff9b:1:1234:5678:9abc:a00:2",
            "64:ff9b:1:1234:5678:9abc:808:808",
        ] {
            assert!(private_destination(a.parse().unwrap()), "{a}");
        }
        for a in [
            "93.184.216.34",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "8.8.8.8",
            "64:ff9b::808:808",
            "64:ff9b:2::a00:2",
        ] {
            assert!(!private_destination(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn mapped_nameserver_matches_in_either_representation() {
        let v4 = "127.0.0.53".parse().unwrap();
        let mapped = "::ffff:127.0.0.53".parse().unwrap();
        assert!(configured_nameserver(mapped, &[v4]));
        assert!(configured_nameserver(v4, &[mapped]));
        assert!(!configured_nameserver(
            "127.0.0.54".parse().unwrap(),
            &[mapped]
        ));
    }

    #[test]
    fn refusal_log_stops_after_one_suppression_notice() {
        let mut seen = Some(Vec::new());
        for i in 0..MAX_LOGGED_REFUSALS {
            let ip = Ipv4Addr::new(10, 0, 0, i as u8);
            assert!(refusal_message(&mut seen, ip.into(), 80).is_some());
            assert!(refusal_message(&mut seen, ip.to_ipv6_mapped().into(), 443).is_none());
        }
        assert_eq!(seen.as_ref().unwrap().len(), MAX_LOGGED_REFUSALS);
        let ip = Ipv4Addr::new(10, 1, 0, 1).into();
        assert_eq!(
            refusal_message(&mut seen, ip, 80).as_deref(),
            Some("network: further refusals not logged")
        );
        assert!(refusal_message(&mut seen, ip, 443).is_none());
        assert!(seen.is_none());
    }

    #[test]
    fn dns_round_trip() {
        let q = dns_query(0x1234, "example.com", 1);
        // a reply: header, the question, one A answer with a compressed name
        let mut r = q.clone();
        r[2] |= 0x80;
        r[7] = 1;
        r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]);
        match dns_parse(&r, 0x1234, 1) {
            Some((false, Lookup::Found(v))) => assert_eq!(v[0].1, vec![93, 184, 216, 34]),
            other => panic!("{other:?}"),
        }
        let mut nx = q.clone();
        nx[2] |= 0x80;
        nx[3] = 3;
        assert!(matches!(
            dns_parse(&nx, 0x1234, 1),
            Some((_, Lookup::NoName))
        ));
    }

    #[test]
    fn sockaddr_dl_layout() {
        let i = Iface {
            index: 2,
            name: "en0".into(),
            linux: "eth0".into(),
            flags: 0x8863,
            mtu: 1500,
            mac: Some([1, 2, 3, 4, 5, 6]),
            v4: vec![],
            v6: vec![],
        };
        let s = sa_dl(&i);
        assert_eq!(s[0] as usize, s.len());
        assert_eq!((s[1], s[2], s[4], s[5], s[6]), (AF_LINK, 2, 6, 3, 6));
        assert_eq!(&s[8..11], b"en0");
        assert_eq!(&s[11..17], &[1, 2, 3, 4, 5, 6]);
    }
}
