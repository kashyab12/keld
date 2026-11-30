//! Namespaces, cgroup and resource limits for one engine process.
//!
//! - **User and network namespace.** Unless the app may use the host's
//!   network, the process moves into a user namespace of its own (its uid
//!   and gid mapped to themselves) and a network namespace that only has a
//!   loopback interface, which it brings up. It then gives up the
//!   capabilities the new user namespace granted. Unprivileged user
//!   namespaces are often unavailable (Docker's default seccomp profile,
//!   Ubuntu's AppArmor restriction); that is probed in a throwaway child
//!   first, and reported, never fatal unless SABLE_SANDBOX=strict.
//! - **cgroup v2.** With SABLE_CGROUP naming a delegated cgroup directory,
//!   the process creates `sable-PID` under it, sets `memory.max`,
//!   `pids.max` and `cpu.max` (SABLE_CGROUP_MEMORY_MAX, _PIDS_MAX, _CPU_MAX;
//!   defaults 4G, 1024, max) and moves itself in. Empty `sable-*` siblings
//!   left by earlier launches are removed.
//! - **rlimits.** No core dumps, no real-time priority, and files at most
//!   16 GiB.

use std::io::Write;

unsafe extern "C" {
    fn syscall(n: i64, ...) -> i64;
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
    fn getuid() -> u32;
    fn getgid() -> u32;
    fn getpid() -> i32;
    fn setrlimit(resource: i32, rlim: *const [u64; 2]) -> i32;
    fn socket(domain: i32, ty: i32, proto: i32) -> i32;
    fn ioctl(fd: i32, req: u64, ...) -> i32;
    fn close(fd: i32) -> i32;
}

const CLONE_NEWUSER: u64 = 0x1000_0000;
const CLONE_NEWNET: u64 = 0x4000_0000;
const CLONE_NEWIPC: u64 = 0x0800_0000;
const UNSHARE: i64 = 97;
const CAPSET: i64 = 91;

fn write_file(path: &str, data: &str) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .write_all(data.as_bytes())
}

/// unshare + id maps + loopback, in the calling process.
fn enter(net: bool) -> Result<(), String> {
    let (uid, gid) = unsafe { (getuid(), getgid()) };
    let flags = CLONE_NEWUSER | CLONE_NEWIPC | if net { CLONE_NEWNET } else { 0 };
    if unsafe { syscall(UNSHARE, flags) } != 0 {
        return Err(format!("unshare: {}", std::io::Error::last_os_error()));
    }
    write_file("/proc/self/setgroups", "deny").map_err(|e| format!("setgroups: {e}"))?;
    write_file("/proc/self/uid_map", &format!("{uid} {uid} 1"))
        .map_err(|e| format!("uid_map: {e}"))?;
    write_file("/proc/self/gid_map", &format!("{gid} {gid} 1"))
        .map_err(|e| format!("gid_map: {e}"))?;
    if net {
        loopback_up()?;
    }
    Ok(())
}

fn loopback_up() -> Result<(), String> {
    // struct ifreq: 16-byte name, then flags (short)
    let mut ifr = [0u8; 40];
    ifr[..2].copy_from_slice(b"lo");
    unsafe {
        let s = socket(2, 2 | 0o2000000, 0); // AF_INET, SOCK_DGRAM | CLOEXEC
        if s < 0 {
            return Err(format!("loopback: {}", std::io::Error::last_os_error()));
        }
        let ok = ioctl(s, 0x8913, ifr.as_mut_ptr()) == 0 && {
            let f = u16::from_le_bytes([ifr[16], ifr[17]]) | 1; // IFF_UP
            ifr[16..18].copy_from_slice(&f.to_le_bytes());
            ioctl(s, 0x8914, ifr.as_mut_ptr()) == 0
        };
        let e = std::io::Error::last_os_error();
        close(s);
        if !ok {
            return Err(format!("loopback up: {e}"));
        }
    }
    Ok(())
}

/// Give up every capability (the new user namespace granted a full set).
fn drop_caps() -> Result<(), String> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    let h = Header {
        version: 0x2008_0522, // _LINUX_CAPABILITY_VERSION_3
        pid: 0,
    };
    let data = [0u32; 6];
    if unsafe { syscall(CAPSET, &h as *const Header, data.as_ptr()) } != 0 {
        return Err(format!("capset: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

/// Move into a private user namespace (and network namespace when `net`).
/// Probed in a child first so a refusal leaves this process untouched.
pub fn isolate(net: bool) -> Result<String, String> {
    if super::threads() != 1 {
        return Err("threads are already running".into());
    }
    let pid = unsafe { fork() };
    if pid < 0 {
        return Err(format!("fork: {}", std::io::Error::last_os_error()));
    }
    if pid == 0 {
        let code = if enter(net).is_ok() { 0 } else { 1 };
        unsafe { _exit(code) };
    }
    let mut status = 0;
    unsafe { waitpid(pid, &mut status, 0) };
    if status != 0 {
        // learn why, without changing this process
        return Err(match probe_reason(net) {
            Some(r) => r,
            None => "refused".into(),
        });
    }
    enter(net)?;
    drop_caps()?;
    Ok(if net {
        "user and network namespace (loopback only)".into()
    } else {
        "user namespace (host network)".into()
    })
}

fn probe_reason(net: bool) -> Option<String> {
    use crate::darwin::sys::{nr, raw};
    let mut p = [0i32; 2];
    if unsafe { raw(nr::PIPE2, [p.as_mut_ptr() as u64, 0, 0, 0, 0, 0]) } != 0 {
        return None;
    }
    let pid = unsafe { fork() };
    if pid == 0 {
        let msg = match enter(net) {
            Ok(()) => String::new(),
            Err(e) => e,
        };
        unsafe {
            raw(
                nr::WRITE,
                [p[1] as u64, msg.as_ptr() as u64, msg.len() as u64, 0, 0, 0],
            );
            _exit(0)
        };
    }
    unsafe { close(p[1]) };
    let mut buf = [0u8; 256];
    let n = unsafe {
        raw(
            nr::READ,
            [
                p[0] as u64,
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
                0,
                0,
                0,
            ],
        )
    };
    unsafe {
        close(p[0]);
        let mut st = 0;
        waitpid(pid, &mut st, 0);
    }
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

pub fn rlimits() {
    // RLIMIT_CORE, RLIMIT_RTPRIO, RLIMIT_FSIZE
    for (res, cur) in [(4, 0u64), (14, 0), (1, 16 << 30)] {
        let l = [cur, cur];
        unsafe { setrlimit(res, &l) };
    }
}

/// Join a fresh child of the delegated cgroup `parent`.
pub fn cgroup(parent: &str) -> Result<String, String> {
    let parent = parent.trim_end_matches('/');
    // sweep empty leftovers
    if let Ok(d) = std::fs::read_dir(parent) {
        for e in d.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("sable-")
                && std::fs::read_to_string(e.path().join("cgroup.procs"))
                    .is_ok_and(|s| s.trim().is_empty())
            {
                let _ = std::fs::remove_dir(e.path());
            }
        }
    }
    let dir = format!("{parent}/sable-{}", unsafe { getpid() });
    std::fs::create_dir(&dir).map_err(|e| format!("{dir}: {e}"))?;
    let get = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
    let mem = get("SABLE_CGROUP_MEMORY_MAX", "4G");
    let pids = get("SABLE_CGROUP_PIDS_MAX", "1024");
    let cpu = get("SABLE_CGROUP_CPU_MAX", "max");
    let mut set = vec![];
    for (f, v) in [("memory.max", &mem), ("pids.max", &pids), ("cpu.max", &cpu)] {
        match write_file(&format!("{dir}/{f}"), v) {
            Ok(()) => set.push(format!("{f}={v}")),
            Err(e) => set.push(format!("{f} not set ({e})")),
        }
    }
    write_file(&format!("{dir}/cgroup.procs"), "0").map_err(|e| format!("{dir}: join: {e}"))?;
    Ok(format!("{dir} ({})", set.join(", ")))
}
