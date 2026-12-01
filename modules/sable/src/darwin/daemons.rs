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
//! The launcher's record supplies the phone home and executable. The broker
//! identifies the connecting process with Linux SO_PEERCRED and gives the
//! daemon its peer's identity over the broker control socket.
//!
//! SABLE_TEST_DAEMON=LABEL:SERVICE:PROGRAM adds a daemon that is not in the
//! runtime (PROGRAM is a host path), for tests such as tests/kernel.rs's
//! two-process bridge fixture.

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
    let p = super::bridge::connect(&broker_socket()?, name)?;
    crate::trace!("daemons: {name} is port {p:#x}");
    m.insert(name.to_string(), p);
    Some(p)
}

// ---- daemon side ----

/// The launcher writes this record before running guest code. For a forked
/// app the unconfined launch proxy writes it for the child it just started.
/// The broker checks the Linux process start time before using the record.
pub fn start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

fn record_path(sock: &str, pid: u32) -> std::path::PathBuf {
    std::path::Path::new(sock)
        .with_extension("clients")
        .join(pid.to_string())
}

pub fn register_launch(pid: u32, exe: &str) -> Option<std::path::PathBuf> {
    let path = record_path(&broker_socket()?, pid);
    let exe = std::fs::canonicalize(exe).ok()?;
    let home = std::env::var("SABLE_SIM_HOME").unwrap_or_else(|_| "/tmp/sable-sim-home".into());
    std::fs::create_dir_all(&home).ok()?;
    let home = std::fs::canonicalize(home).ok()?;
    let record = format!(
        "{}\0{}\0{}",
        start_time(pid)?,
        home.to_str()?,
        exe.to_str()?
    );
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, record).ok()?;
    std::fs::rename(tmp, &path).ok()?;
    Some(path)
}

/// A cold launch cannot remove its own record after confinement. Reclaim
/// finished launches, including proxies killed before their normal cleanup.
fn prune_clients(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if start_time(pid).is_none() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

struct Client {
    token: [u32; 8],
    home: String,
    exe: String,
}

fn client(sock: &str, fd: u64) -> Option<Client> {
    let mut cred = [0u32; 3]; // Linux ucred: pid, uid, gid
    let mut len = 12u32;
    sys::call(
        nr::GETSOCKOPT,
        [
            fd,
            1,
            17,
            cred.as_mut_ptr() as u64,
            &mut len as *mut _ as u64,
            0,
        ],
    )
    .ok()?;
    let [pid, uid, gid] = cred;
    let start = start_time(pid)?;
    let version = start as u32;
    let token = [uid, uid, gid, uid, gid, pid, pid, version];
    let record = std::fs::read_to_string(record_path(sock, pid)).unwrap_or_default();
    let mut fields = record.splitn(3, '\0');
    let (home, exe) = if fields.next().and_then(|v| v.parse().ok()) == Some(start) {
        (fields.next()?.to_owned(), fields.next()?.to_owned())
    } else {
        (String::new(), String::new())
    };
    Some(Client { token, home, exe })
}

#[derive(Clone)]
pub struct Peer {
    pub token: [u32; 8],
    pub exe: String,
    pub identity: super::codesign::Identity,
}

static PEERS: Mutex<Vec<(u32, Peer)>> = Mutex::new(Vec::new());

pub fn peer(pid: u32) -> Option<Peer> {
    PEERS
        .lock()
        .unwrap()
        .iter()
        .find(|(_, p)| p.token[5] == pid)
        .map(|(_, p)| p.clone())
}

/// `--bridge-fd N`: the broker hands this daemon its client connections on
/// N; each is served on a thread of its own once the guest has checked the
/// service in.
pub fn serve_broker_fd(fd: u64) {
    super::thread::spawn_host("bridge-accept", move || {
        loop {
            let mut buf = [0u8; 8192];
            let Some((n, cfd)) = recv_fd(fd, &mut buf) else {
                break;
            };
            let Some(cfd) = cfd else { continue };
            // The control channel belongs to the broker. A client hello
            // carries only the service name and cannot change the peer.
            let Some((service, metadata)) =
                buf[..n].split_at_checked(32).and_then(|(token, rest)| {
                    let mut audit = [0u32; 8];
                    for (v, b) in audit.iter_mut().zip(token.chunks_exact(4)) {
                        *v = u32::from_le_bytes(b.try_into().ok()?);
                    }
                    let (service, exe) = std::str::from_utf8(rest).ok()?.split_once('\0')?;
                    Some((service.to_owned(), (audit, exe.to_owned())))
                })
            else {
                let _ = sys::call(nr::CLOSE, [cfd, 0, 0, 0, 0, 0]);
                continue;
            };
            let conn = super::bridge::attach(cfd);
            let (audit, exe) = metadata;
            if !exe.is_empty() {
                let identity = std::fs::read(&exe)
                    .map(|b| super::codesign::parse(&b))
                    .unwrap_or_default();
                PEERS.lock().unwrap().push((
                    conn,
                    Peer {
                        token: audit,
                        exe,
                        identity,
                    },
                ));
            }
            super::thread::spawn_host("bridge", move || {
                super::bridge::serve(conn, Some(audit), |name| {
                    if name != service {
                        return None;
                    }
                    // the guest checks its services in early; wait for it
                    for _ in 0..300 {
                        if let Some(p) = super::services::checked_in(name) {
                            return Some(p);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    None
                });
                PEERS.lock().unwrap().retain(|(id, _)| *id != conn);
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
    /// `program` is a host path (SABLE_TEST_DAEMON), not one in the runtime
    pub host_path: bool,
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
                host_path: false,
            });
        }
    }
    if let Ok(t) = std::env::var("SABLE_TEST_DAEMON") {
        let mut f = t.splitn(3, ':');
        if let (Some(label), Some(service), Some(program)) = (f.next(), f.next(), f.next()) {
            out.push(Daemon {
                label: label.into(),
                program: program.into(),
                // the guest knows it is the daemon side
                env: vec![("SABLE_TEST_DAEMON".into(), label.into())],
                services: vec![service.into()],
                host_path: true,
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
    let clients = std::path::Path::new(sock).with_extension("clients");
    if std::fs::create_dir_all(&clients).is_err() {
        return 1;
    }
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
    prune_clients(&clients);
    let mut last_prune = std::time::Instant::now();
    let mut running: HashMap<(String, String), Running> = HashMap::new();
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
        if last_prune.elapsed().as_secs() >= 60 {
            prune_clients(&clients);
            last_prune = std::time::Instant::now();
        }
        let timeout = [1i64, 0]; // SO_RCVTIMEO during the hello
        let _ = sys::call(nr::SETSOCKOPT, [c, 1, 20, timeout.as_ptr() as u64, 16, 0]);
        // the client's hello names the service; peek, the daemon reads it
        // MSG_WAITALL for a short fixed header: a stream may split the
        // hello across writes. Peek so the daemon's bridge can consume it.
        let peek = |buf: &mut [u8]| {
            sys::call(
                nr::RECVFROM,
                [c, buf.as_mut_ptr() as u64, buf.len() as u64, 0x102, 0, 0],
            )
            .ok()
                == Some(buf.len() as u64)
        };
        let mut head = [0u8; 5];
        let service = (|| {
            if !peek(&mut head) || head[4] != 1 {
                return None;
            }
            let size = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
            if !(2..=256).contains(&size) {
                return None;
            }
            let mut buf = vec![0; size + 4];
            if !peek(&mut buf) {
                return None;
            }
            String::from_utf8(buf[5..].to_vec()).ok()
        })()
        .unwrap_or_default();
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
        let per_device = PER_DEVICE.contains(&service.as_str());
        let Some(client) = client(sock, c) else {
            let _ = sys::call(nr::CLOSE, [c, 0, 0, 0, 0, 0]);
            continue;
        };
        if per_device && client.home.is_empty() {
            let _ = sys::call(nr::CLOSE, [c, 0, 0, 0, 0, 0]);
            continue;
        }
        let phone = if per_device { client.home.as_str() } else { "" };
        let key = (d.label.clone(), phone.to_owned());
        let dhome = if per_device {
            phone.to_owned()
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
            let log = if per_device {
                let id = crate::ui::hex(&crate::ui::sha256(phone.as_bytes())[..8]);
                format!("{home}/{}-{id}.log", d.label)
            } else {
                format!("{home}/{}.log", d.label)
            };
            match start(
                &exe,
                root,
                &dhome,
                &log,
                sock,
                d,
                per_device.then_some(&client),
            ) {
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
        let mut data = Vec::new();
        for v in client.token {
            data.extend(v.to_le_bytes());
        }
        data.extend(service.as_bytes());
        data.push(0);
        if per_device {
            data.extend(client.exe.as_bytes());
        }
        let blocking = [0i64; 2];
        let _ = sys::call(nr::SETSOCKOPT, [c, 1, 20, blocking.as_ptr() as u64, 16, 0]);
        if !send_fd(r.ctl, &data, c) {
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

fn start(
    exe: &str,
    root: &str,
    dhome: &str,
    log: &str,
    sock: &str,
    d: &Daemon,
    client: Option<&Client>,
) -> Option<Running> {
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
        .arg(if d.host_path {
            d.program.clone()
        } else {
            format!("{root}{}", d.program)
        })
        .env("SABLE_SIM_HOME", dhome)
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
    if let Some(client) = client {
        // The runtime reads each peer's executable when it checks its identity.
        // sabled runs apps from its shared bundle store, or from this phone's
        // installed apps directory for cold launches. Standalone grants one file.
        let exe = std::path::Path::new(&client.exe);
        let bundles =
            std::env::var_os("SABLE_BROKER_BUNDLES").and_then(|p| std::fs::canonicalize(p).ok());
        let apps = std::path::Path::new(&client.home).with_file_name("apps");
        let images = if let Some(store) = bundles.as_deref().filter(|s| exe.starts_with(s)) {
            store
        } else if std::env::var_os("SABLE_BROKER_BUNDLES").is_some() && exe.starts_with(&apps) {
            &apps
        } else {
            exe
        };
        cmd.env("SABLE_DAEMON_IMAGES", images);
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
