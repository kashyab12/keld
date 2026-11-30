//! System daemons from the imported runtime (trustd, ...), each run as a
//! Sable process of its own and reached over the Mach bridge (bridge.rs).
//!
//! The broker (`sable sim --broker SOCKET --root ROOT`) listens on a Unix
//! socket. A client process connects when it first looks a daemon's service
//! up (its bootstrap lookup, through `lookup`), and the broker starts that
//! daemon if it is not running (`sable sim --bridge-fd N PROGRAM`, with the
//! program, environment and services from the runtime's LaunchDaemons
//! plist) and hands it the connection with SCM_RIGHTS. A daemon is started
//! once per broker and shared by the broker's clients; sabled runs one
//! broker per tenant, and a standalone `sable sim` starts its own.
//!
//! Which services are bridged: SABLE_DAEMON_SERVICES (comma-separated),
//! default com.apple.trustd and com.apple.containermanagerd. SABLE_DAEMONS=off
//! turns daemons off. Daemons whose state belongs to one device run once
//! per phone, with the phone's data directory as their home, as each
//! Simulator device runs its own (containermanagerd: app group containers
//! under Containers/Shared/AppGroup); the others once per broker.
//!
//! A client says who it is when it connects: the bridge's hello carries the
//! service name, then (NUL-separated) the phone's data directory, its pid,
//! its signing identifier, its cdhash (hex) and its entitlements. A daemon answers csops and
//! proc_info about that pid from it (codesign.rs), as XNU answers about a
//! client from the kernel's record of its signature.

use super::sys::{self, nr};
use std::collections::HashMap;
use std::sync::Mutex;

pub const DEFAULT_SERVICES: &str = "com.apple.trustd,com.apple.containermanagerd";

/// Daemons that run once per phone (their state is the device's).
const PER_DEVICE: &[&str] = &["com.apple.containermanagerd"];

fn services_allowed() -> Vec<String> {
    std::env::var("SABLE_DAEMON_SERVICES")
        .unwrap_or_else(|_| DEFAULT_SERVICES.into())
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn enabled() -> bool {
    std::env::var("SABLE_DAEMONS").as_deref() != Ok("off")
}

/// The broker socket clients connect to (set by sabled or `prepare`).
fn broker_socket() -> Option<String> {
    std::env::var("SABLE_DAEMON_SOCK")
        .ok()
        .filter(|s| !s.is_empty())
}

// ---- client side ----

static PROXIES: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

/// Whether a lookup of `name` is answered by a daemon.
pub fn served(name: &str) -> bool {
    enabled() && broker_socket().is_some() && services_allowed().iter().any(|s| s == name)
}

/// Bootstrap lookup of a daemon's service: a proxy for its port, the same
/// one for every lookup while the daemon lives.
pub fn lookup(name: &str) -> Option<u32> {
    if !served(name) {
        return None;
    }
    let mut g = PROXIES.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(&p) = m.get(name) {
        if !matches!(
            super::mach::kind_of(p),
            Some(super::mach::Kind::DeadName) | None
        ) {
            return Some(p);
        }
    }
    // who is asking (see the module comment)
    let me = super::codesign::own();
    let cdhash: String = me.cdhash.iter().map(|b| format!("{b:02x}")).collect();
    let hello = format!(
        "{name}\0{}\0{}\0{}\0{cdhash}\0{}",
        std::env::var("SABLE_SIM_HOME").unwrap_or_default(),
        unsafe { sys::getpid() },
        me.identifier,
        String::from_utf8_lossy(&me.entitlements)
    );
    let p = super::bridge::connect(&broker_socket()?, &hello)?;
    crate::trace!("daemons: {name} is port {p:#x}");
    m.insert(name.to_string(), p);
    Some(p)
}

// ---- daemon side ----

/// A client connected to this daemon, as it introduced itself.
#[derive(Clone, Debug)]
pub struct Peer {
    pub conn: u32,
    pub pid: u32,
    pub home: String,
    pub identity: super::codesign::Identity,
}

static PEERS: Mutex<Vec<Peer>> = Mutex::new(Vec::new());

/// Record the client of `conn` from its hello; returns the service name.
fn register_peer(conn: u32, hello: &str) -> String {
    let mut f = hello.splitn(6, '\0');
    let name = f.next().unwrap_or("").to_string();
    let home = f.next().unwrap_or("").to_string();
    let pid = f.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let identifier = f.next().unwrap_or("").to_string();
    let hex = f.next().unwrap_or("");
    let mut cdhash = [0u8; 20];
    for (k, b) in cdhash.iter_mut().enumerate() {
        *b = hex
            .get(k * 2..k * 2 + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .unwrap_or(0);
    }
    let entitlements = f.next().unwrap_or("").as_bytes().to_vec();
    if pid != 0 {
        let mut v = PEERS.lock().unwrap();
        v.retain(|p| p.pid != pid);
        v.push(Peer {
            conn,
            pid,
            home,
            identity: super::codesign::Identity {
                identifier,
                entitlements,
                cdhash,
            },
        });
    }
    name
}

/// A client of this daemon by pid. A message that came over the bridge
/// still carries this process's own audit token (mach.rs), so a daemon
/// asking about its own pid while exactly one client is connected means
/// that client.
pub fn peer(pid: u32) -> Option<Peer> {
    let v = PEERS.lock().unwrap();
    if let Some(p) = v.iter().find(|p| p.pid == pid) {
        return Some(p.clone());
    }
    None
}

/// The one client connected to this daemon, if there is exactly one.
pub fn sole_peer() -> Option<Peer> {
    let mut v = PEERS.lock().unwrap();
    v.retain(|p| super::bridge::connected(p.conn));
    (v.len() == 1).then(|| v[0].clone())
}

/// `--bridge-fd N`: the broker hands this daemon its client connections on
/// N; each is served on a thread of its own once the guest has checked the
/// service in.
static IS_DAEMON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this process is a daemon serving bridge clients.
pub fn is_daemon() -> bool {
    IS_DAEMON.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn serve_broker_fd(fd: u64) {
    IS_DAEMON.store(true, std::sync::atomic::Ordering::Relaxed);
    super::thread::spawn_host("bridge-accept", move || {
        loop {
            let mut buf = [0u8; 256];
            let Some((n, cfd)) = recv_fd(fd, &mut buf) else {
                break;
            };
            let Some(cfd) = cfd else { continue };
            let _ = n;
            let conn = super::bridge::attach(cfd);
            super::thread::spawn_host("bridge", move || {
                super::bridge::serve(conn, |hello| {
                    let name = register_peer(conn, hello);
                    let name = name.as_str();
                    // the guest checks its services in early; wait for it
                    for _ in 0..300 {
                        if let Some(p) = super::services::checked_in(name) {
                            return Some(p);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    None
                })
            });
        }
        // the broker went away: so does this daemon
        super::exit(0)
    });
}

/// Receive one message with an optional descriptor (SCM_RIGHTS).
fn recv_fd(fd: u64, buf: &mut [u8]) -> Option<(usize, Option<u64>)> {
    loop {
        let mut iov = [buf.as_mut_ptr() as u64, buf.len() as u64];
        let mut ctl = [0u64; 4];
        let mut h = [0u64; 7];
        h[2] = iov.as_mut_ptr() as u64;
        h[3] = 1;
        h[4] = ctl.as_mut_ptr() as u64;
        h[5] = 32;
        match sys::call(
            nr::RECVMSG,
            [fd, h.as_mut_ptr() as u64, 0x4000_0000, 0, 0, 0],
        ) {
            Ok(0) => return None,
            Ok(n) => {
                let c = unsafe { std::slice::from_raw_parts(ctl.as_ptr() as *const u8, 32) };
                let level = u32::from_le_bytes(c[8..12].try_into().unwrap());
                let ty = u32::from_le_bytes(c[12..16].try_into().unwrap());
                let got = (h[5] >= 20 && level == 1 && ty == 1)
                    .then(|| u32::from_le_bytes(c[16..20].try_into().unwrap()) as u64);
                return Some((n as usize, got));
            }
            Err(4) => continue,
            Err(_) => return None,
        }
    }
}

fn send_fd(sock: u64, data: &[u8], fd: u64) -> bool {
    let mut iov = [data.as_ptr() as u64, data.len() as u64];
    let mut ctl = [0u8; 24];
    ctl[0..8].copy_from_slice(&20u64.to_le_bytes());
    ctl[8..12].copy_from_slice(&1u32.to_le_bytes());
    ctl[12..16].copy_from_slice(&1u32.to_le_bytes());
    ctl[16..20].copy_from_slice(&(fd as u32).to_le_bytes());
    let mut h = [0u64; 7];
    h[2] = iov.as_mut_ptr() as u64;
    h[3] = 1;
    h[4] = ctl.as_mut_ptr() as u64;
    h[5] = 24;
    sys::call(nr::SENDMSG, [sock, h.as_mut_ptr() as u64, 0x4000, 0, 0, 0]).is_ok()
}

// ---- the broker ----

#[derive(Clone, Debug)]
pub struct Daemon {
    pub label: String,
    pub program: String,
    pub env: Vec<(String, String)>,
    pub services: Vec<String>,
}

/// The runtime's launch daemons (System/Library/LaunchDaemons/*.plist).
pub fn launch_daemons(root: &str) -> Vec<Daemon> {
    use super::bplist::Value;
    let dir = format!("{root}/System/Library/LaunchDaemons");
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return out;
    };
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("plist") {
            continue;
        }
        let Some(p) = super::bplist::read(&path.to_string_lossy()) else {
            continue;
        };
        let label = p
            .get("Label")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let program = p
            .get("Program")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| match p.get("ProgramArguments") {
                Some(Value::Array(a)) => a.first().and_then(|v| v.as_str()).map(str::to_string),
                _ => None,
            });
        let services = match p.get("MachServices") {
            Some(Value::Dict(d)) => d.iter().map(|(k, _)| k.clone()).collect(),
            _ => Vec::new(),
        };
        let env = match p.get("EnvironmentVariables") {
            Some(Value::Dict(d)) => d
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect(),
            _ => Vec::new(),
        };
        if let (false, Some(program)) = (label.is_empty(), program) {
            out.push(Daemon {
                label,
                program,
                env,
                services,
            });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

struct Running {
    child: std::process::Child,
    ctl: u64,
}

/// `sable sim --broker SOCKET --root ROOT [--home DIR]`: run until stdin
/// closes (the process that started it is gone).
pub fn broker(sock: &str, root: &str, home: &str) -> i32 {
    let daemons = launch_daemons(root);
    let allowed = services_allowed();
    let _ = std::fs::remove_file(sock);
    let lfd = match sys::call(nr::SOCKET, [1, 1 | 0o2000000, 0, 0, 0, 0]) {
        Ok(fd) => fd,
        Err(e) => {
            eprintln!("sable broker: socket: errno {e}");
            return 1;
        }
    };
    let mut sa = vec![1u8, 0];
    sa.extend_from_slice(sock.as_bytes());
    sa.push(0);
    if sys::call(
        nr::BIND,
        [lfd, sa.as_ptr() as u64, sa.len() as u64, 0, 0, 0],
    )
    .is_err()
        || sys::call(nr::LISTEN, [lfd, 64, 0, 0, 0, 0]).is_err()
    {
        eprintln!("sable broker: cannot listen on {sock}");
        return 1;
    }
    let exe = std::env::current_exe().map_or("sable".into(), |p| p.to_string_lossy().into_owned());
    let mut running: HashMap<String, Running> = HashMap::new();
    loop {
        // the listening socket and stdin (closed when the owner exits)
        // struct pollfd { int fd; short events; short revents; }
        let mut fds = [lfd as i32, 0x1, 0, 0x1 | 0x10];
        let r = unsafe { sys::raw(nr::PPOLL, [fds.as_mut_ptr() as u64, 2, 0, 0, 8, 0]) };
        if r < 0 {
            continue;
        }
        if (fds[3] >> 16) as i16 & (0x1 | 0x10 | 0x8) != 0 {
            break; // stdin readable or hung up: the owner is gone
        }
        if (fds[1] >> 16) as i16 & 1 == 0 {
            continue;
        }
        let Ok(c) = sys::call(nr::ACCEPT4, [lfd, 0, 0, 0o2000000, 0, 0]) else {
            continue;
        };
        // the client's hello names the service; peek, the daemon reads it
        let mut head = vec![0u8; 64 * 1024];
        let n = sys::call(
            nr::RECVFROM,
            [c, head.as_mut_ptr() as u64, head.len() as u64, 0x2, 0, 0],
        )
        .unwrap_or(0) as usize;
        let hello = if n > 5 && head[4] == 1 {
            let len = (u32::from_le_bytes(head[0..4].try_into().unwrap()) as usize).min(n) - 1;
            String::from_utf8_lossy(&head[5..5 + len.min(n - 5)]).into_owned()
        } else {
            String::new()
        };
        let mut parts = hello.split('\0');
        let service = parts.next().unwrap_or("").to_string();
        let phone = parts.next().unwrap_or("").to_string();
        let d = daemons
            .iter()
            .find(|d| d.services.contains(&service))
            .filter(|_| allowed.contains(&service));
        let Some(d) = d else {
            eprintln!("sable broker: no daemon for \"{service}\"");
            let _ = sys::call(nr::CLOSE, [c, 0, 0, 0, 0, 0]);
            continue;
        };
        // a per-device daemon: one per phone, at home in the phone's data
        let per_device = PER_DEVICE.contains(&service.as_str()) && !phone.is_empty();
        let key = if per_device {
            format!("{}@{phone}", d.label)
        } else {
            d.label.clone()
        };
        let dhome = if per_device {
            phone.clone()
        } else {
            format!("{home}/{}", d.label)
        };
        if let Some(r) = running.get_mut(&key) {
            if !matches!(r.child.try_wait(), Ok(None)) {
                let _ = sys::call(nr::CLOSE, [r.ctl, 0, 0, 0, 0, 0]);
                running.remove(&key);
            }
        }
        if !running.contains_key(&key) {
            let log = format!("{home}/{}.log", key.replace('/', "_"));
            match start(&exe, root, &dhome, &log, sock, d) {
                Some(r) => {
                    eprintln!(
                        "sable broker: started {} (pid {}) for {service}",
                        d.label,
                        r.child.id()
                    );
                    running.insert(key.clone(), r);
                }
                None => {
                    let _ = sys::call(nr::CLOSE, [c, 0, 0, 0, 0, 0]);
                    continue;
                }
            }
        }
        let r = &running[&key];
        if !send_fd(r.ctl, service.as_bytes(), c) {
            eprintln!("sable broker: cannot hand a connection to {}", d.label);
        }
        let _ = sys::call(nr::CLOSE, [c, 0, 0, 0, 0, 0]);
    }
    for (_, mut r) in running {
        let _ = r.child.kill();
        let _ = r.child.wait();
    }
    let _ = std::fs::remove_file(sock);
    // a standalone app's broker: its directory goes with it
    if let Ok(d) = std::env::var("SABLE_BROKER_CLEANUP") {
        if d.starts_with("/tmp/sable-daemons-") {
            let _ = std::fs::remove_dir_all(d);
        }
    }
    0
}

fn start(exe: &str, root: &str, dhome: &str, log: &str, sock: &str, d: &Daemon) -> Option<Running> {
    let mut sv = [0i32; 2];
    // SOCK_SEQPACKET: one hand-off per message
    sys::call(
        nr::SOCKETPAIR,
        [1, 5 | 0o2000000, 0, sv.as_mut_ptr() as u64, 0, 0],
    )
    .ok()?;
    let (mine, theirs) = (sv[0] as u64, sv[1] as u64);
    // the daemon inherits its end
    let _ = sys::call(nr::FCNTL, [theirs, 2, 0, 0, 0, 0]);
    let _ = std::fs::create_dir_all(dhome);
    let _ = std::fs::create_dir_all(std::path::Path::new(log).parent()?);
    let log = std::fs::File::create(log).ok()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("sim")
        .arg("--root")
        .arg(root)
        .arg("--bridge-fd")
        .arg(theirs.to_string())
        .arg(format!("{root}{}", d.program))
        .env("SABLE_SIM_HOME", &dhome)
        .env("SABLE_DAEMON_SOCK", sock)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().ok()?)
        .stderr(log);
    // the app's guest environment (its agent, device type) is not the daemon's;
    // os_log settings (SIMCTL_CHILD_OS_ACTIVITY_*) pass, for debugging daemons
    for (k, _) in std::env::vars() {
        if k.starts_with("SIMCTL_CHILD_") && !k.starts_with("SIMCTL_CHILD_OS_ACTIVITY_") {
            cmd.env_remove(k);
        }
    }
    for (k, v) in &d.env {
        cmd.env(format!("SIMCTL_CHILD_{k}"), v);
    }
    let child = cmd.spawn();
    let _ = sys::call(nr::CLOSE, [theirs, 0, 0, 0, 0, 0]);
    match child {
        Ok(child) => Some(Running { child, ctl: mine }),
        Err(e) => {
            eprintln!("sable broker: cannot start {}: {e}", d.label);
            let _ = sys::call(nr::CLOSE, [mine, 0, 0, 0, 0, 0]);
            None
        }
    }
}

/// A standalone `sable sim` app (no SABLE_DAEMON_SOCK): start a broker of
/// its own before confinement. It lives as long as this process (its stdin
/// is a pipe only we hold).
pub fn prepare(root: &str) {
    if !enabled() || broker_socket().is_some() {
        return;
    }
    let dir = format!("/tmp/sable-daemons-{}", unsafe { sys::getpid() });
    if std::fs::create_dir_all(format!("{dir}/home")).is_err() {
        return;
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let sock = format!("{dir}/broker.sock");
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let child = std::process::Command::new(exe)
        .args(["sim", "--broker", &sock, "--root", root, "--home"])
        .arg(format!("{dir}/home"))
        .env("SABLE_BROKER_CLEANUP", &dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(
            std::fs::File::create(format!("{dir}/broker.log"))
                .map(std::process::Stdio::from)
                .unwrap_or(std::process::Stdio::null()),
        )
        .spawn();
    let Ok(mut child) = child else {
        return;
    };
    // keep the pipe's write end open for our lifetime (never written)
    if let Some(stdin) = child.stdin.take() {
        std::mem::forget(stdin);
    }
    std::mem::forget(child);
    // wait for the socket to appear
    for _ in 0..100 {
        if std::path::Path::new(&sock).exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    unsafe { std::env::set_var("SABLE_DAEMON_SOCK", &sock) };
}
