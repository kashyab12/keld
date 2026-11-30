//! Fork server ("zygote"): launch an app once up to the moment dyld_sim calls
//! its `main`, then fork a copy of that process for every launch.
//!
//! By the time dyld calls `main` it has mapped the shared cache, loaded and
//! bound the app's whole dependency closure (about 560 images for a SwiftUI
//! app: most of the launch), and run every initializer (libSystem, libobjc,
//! the Swift runtime, CoreFoundation, Foundation, UIKit, SwiftUI, the agent's
//! constructor and the app's own). At that point the process has one thread
//! (the main thread, inside the `notifyMonitorOfMainCalled` helper), no host
//! service threads and no open files, so `fork` copies it whole: every child
//! shares those pages copy-on-write and starts at the app's `main`, running
//! exactly the code a normal launch runs from there on.
//!
//! The fork point is the app's `main`, not an app-independent one: dyld_sim
//! binds a process to its main executable (image 0, `@executable_path`,
//! `NSBundle.mainBundle`) and refuses to dlopen another one, so a template
//! is per app, runtime, device type and environment (the key below).
//!
//! `sable sim --zygote DIR ...` is the client. It hashes everything that can
//! change the process before `main` into a key, connects to `DIR/KEY.sock`,
//! and if nothing listens there starts `sable sim --zygote-serve DIR/KEY.sock
//! ...` (the template, detached, log in `DIR/KEY.log`) and waits for it. It
//! sends the per-launch settings and its stdin/stdout/stderr; the template
//! forks; the child takes them over and answers `pid N`. The client stays
//! as the child's proxy: it forwards SIGINT/SIGTERM/SIGHUP, exits with the
//! child's status (`exit N` on the socket, 137 if the child vanished), and
//! the child exits when the client goes away.
//!
//! What the child redoes, because fork changes it:
//! - Linux thread id of the main thread (Sable's thread table) and the
//!   per-thread profiling timer;
//! - the pid: libsystem_kernel caches it in `__current_pid`, which the child
//!   clears, as Darwin's own fork-child path does, so `getpid` and everything
//!   that detects a fork by pid (arc4random) see the new process;
//! - stdio, working directory, frame ring/notify/input and frames options,
//!   SABLE_EXIT_AFTER, SABLE_TIMING/SABLE_PROFILE, and the agent's launch
//!   clock (`SABLE_T0_US`, rewritten in place in the guest environment).
//!
//! Mach ports, kqueues, the address-space map and the TPIDRRO rewrites live
//! in this process's memory and are copied with it; nothing refers to
//! another process.

use super::{log, sys};
use std::ffi::c_void;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

unsafe extern "C" {
    fn fork() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn dup2(a: i32, b: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn flock(fd: i32, op: i32) -> i32;
    fn setsid() -> i32;
    fn signal(sig: i32, h: usize) -> usize;
    fn poll(fds: *mut c_void, n: u64, timeout: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
}

#[repr(C)]
struct IoVec {
    base: *mut c_void,
    len: usize,
}

#[repr(C)]
struct MsgHdr {
    name: *mut c_void,
    namelen: u32,
    iov: *mut IoVec,
    iovlen: usize,
    control: *mut c_void,
    controllen: usize,
    flags: i32,
}

const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const SIGCHLD: i32 = 17;
const SIG_IGN: usize = 1;

/// `--zygote-serve SOCK`: this process is a template.
pub static SERVE: Mutex<Option<String>> = Mutex::new(None);
/// In a child: the connection to the client, for the exit status.
static CONN: AtomicI32 = AtomicI32::new(-1);
/// How long fork() took, seen from the child (ns).
static FORK_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Guest environment variables that differ per launch of one template (the
/// phone's data container). A template reserves ENV_RESERVE bytes after each
/// (loader.rs) and a child writes its own value there: they are only bytes
/// on the stack until libSystem's initializer reads them, in the child.
pub const PER_LAUNCH_ENV: &[&str] = &[
    "HOME",
    "CFFIXED_USER_HOME",
    "TMPDIR",
    "IPHONE_SHARED_RESOURCES_DIRECTORY",
    "SIMULATOR_SHARED_RESOURCES_DIRECTORY",
];
pub const ENV_RESERVE: usize = 1024;

pub fn serving() -> bool {
    SERVE.lock().unwrap().is_some()
}

/// Send `data` and file descriptors in one message.
fn send_fds(fd: i32, data: &[u8], fds: &[i32]) -> std::io::Result<()> {
    let mut iov = IoVec {
        base: data.as_ptr() as *mut c_void,
        len: data.len(),
    };
    // cmsghdr: len (u64), level (i32), type (i32), then the fds
    let mut ctl = vec![0u8; 16 + 4 * fds.len().max(1) + 8];
    let clen = 16 + 4 * fds.len();
    ctl[0..8].copy_from_slice(&(clen as u64).to_le_bytes());
    ctl[8..12].copy_from_slice(&SOL_SOCKET.to_le_bytes());
    ctl[12..16].copy_from_slice(&SCM_RIGHTS.to_le_bytes());
    for (i, f) in fds.iter().enumerate() {
        ctl[16 + 4 * i..20 + 4 * i].copy_from_slice(&f.to_le_bytes());
    }
    let msg = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: ctl.as_mut_ptr() as *mut c_void,
        controllen: (clen + 7) & !7,
        flags: 0,
    };
    if unsafe { sendmsg(fd, &msg, 0) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Receive one message (up to 64 KiB) and up to 8 file descriptors.
fn recv_fds(fd: i32) -> std::io::Result<(Vec<u8>, Vec<i32>)> {
    let mut buf = vec![0u8; 65536];
    let mut iov = IoVec {
        base: buf.as_mut_ptr() as *mut c_void,
        len: buf.len(),
    };
    let mut ctl = vec![0u8; 16 + 4 * 8];
    let mut msg = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: ctl.as_mut_ptr() as *mut c_void,
        controllen: ctl.len(),
        flags: 0,
    };
    let n = unsafe {
        recvmsg(fd, &mut msg, 0x4000_0000 /* MSG_CMSG_CLOEXEC */)
    };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    buf.truncate(n as usize);
    let mut fds = vec![];
    if msg.controllen >= 16 {
        let clen = u64::from_le_bytes(ctl[0..8].try_into().unwrap()) as usize;
        let mut o = 16;
        while o + 4 <= clen.min(ctl.len()) {
            fds.push(i32::from_le_bytes(ctl[o..o + 4].try_into().unwrap()));
            o += 4;
        }
    }
    Ok((buf, fds))
}

/// The stream was accepted by the template. SCM_CREDENTIALS identifies
/// the forked child that wrote the first reply on it. Read the credentials
/// without consuming the reply line.
fn reply_sender(stream: &UnixStream) -> Option<i32> {
    let mut byte = 0u8;
    let mut iov = IoVec {
        base: (&mut byte as *mut u8).cast(),
        len: 1,
    };
    let mut control = [0u64; 4];
    let mut msg = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: control.as_mut_ptr().cast(),
        controllen: 32,
        flags: 0,
    };
    // With SO_PASSCRED Linux puts SCM_CREDENTIALS first. Its cmsghdr and
    // ucred fill the control buffer, leaving no room for descriptor rights.
    if unsafe {
        recvmsg(stream.as_raw_fd(), &mut msg, 2 /* MSG_PEEK */)
    } != 1
        || msg.controllen < 28
        || control[0] != 28
        || control[1] != (2u64 << 32) | 1
    {
        return None;
    }
    Some(control[2] as i32)
}

/// Per-launch settings, `key=value` lines.
#[derive(Default, Debug)]
struct Request {
    cwd: Option<String>,
    ring: Option<String>,
    notify: Option<String>,
    slots: Option<u32>,
    frames: Option<String>,
    input: Option<String>,
    exit_after: Option<u64>,
    timing: bool,
    profile: Option<String>,
    t0_us: Option<String>,
    home: Option<String>,
    broker: Option<String>,
}

fn parse_request(b: &[u8]) -> Request {
    let mut r = Request::default();
    for line in String::from_utf8_lossy(b).lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.to_string();
        match k {
            "cwd" => r.cwd = Some(v),
            "ring" => r.ring = Some(v),
            "notify" => r.notify = Some(v),
            "slots" => r.slots = v.parse().ok(),
            "frames" => r.frames = Some(v),
            "input" => r.input = Some(v),
            "exit_after" => r.exit_after = v.parse().ok(),
            "timing" => r.timing = v == "1",
            "profile" => r.profile = Some(v),
            "t0_us" => r.t0_us = Some(v),
            "home" => r.home = Some(v),
            "broker" => r.broker = Some(v),
            _ => {}
        }
    }
    r
}

/// Where a template parks.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum ForkAt {
    /// dyld has loaded and bound everything; no initializer has run
    Initializers,
    /// every initializer has run; dyld is about to call `main`
    Main,
}

/// SABLE_ZYGOTE_FORK_AT=initializers (default) or main.
pub fn fork_at() -> ForkAt {
    match std::env::var("SABLE_ZYGOTE_FORK_AT").as_deref() {
        Ok("main") => ForkAt::Main,
        _ => ForkAt::Initializers,
    }
}

/// Called from dyld's monitor notifications: a template at its fork point
/// serves launches until killed, and returns only in a child.
pub fn fork_point(at: ForkAt) {
    if at != fork_at() {
        return;
    }
    let Some(path) = SERVE.lock().unwrap().clone() else {
        return;
    };
    super::prof::mark(&format!("zygote: template ready (at {at:?})"));
    // the runtime prefetch threads end first; then let the kernel reap them
    super::prefetch::wait();
    super::prefetch::before_fork();
    let mut tasks = 0;
    for _ in 0..200 {
        tasks = std::fs::read_dir("/proc/self/task").map_or(0, |d| d.count());
        if tasks == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if tasks != 1 {
        // a thread that does not survive fork may hold a lock or own state
        log(&format!(
            "zygote: {tasks} threads at the fork point (expected 1); not forking from here"
        ));
        super::exit(70);
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log(&format!("zygote: cannot listen on {path}: {e}"));
            super::exit(71);
        }
    };
    // children are reaped by the kernel; clients learn their status directly
    unsafe { signal(SIGCHLD, SIG_IGN) };
    // and the prefetch helper that may have ended before that
    while unsafe {
        waitpid(-1, std::ptr::null_mut(), 1 /* WNOHANG */)
    } > 0
    {}
    let base = base_of(&path).to_string();
    let _ = std::fs::write(
        format!("{base}.pid"),
        format!("{}\n", unsafe { sys::getpid() }),
    );
    let _ = std::fs::write(format!("{base}.used"), "");
    let idle = idle_secs();
    log(&format!(
        "zygote: template ready on {path} (exits after {} s without a launch)",
        idle
    ));
    loop {
        if idle > 0 {
            let mut pfd = [listener.as_raw_fd() as u64 | (1u64 << 32)]; // fd, POLLIN
            let ms = (idle * 1000).min(i32::MAX as u64) as i32;
            let n = unsafe { poll(pfd.as_mut_ptr() as *mut c_void, 1, ms) };
            if n == 0 {
                log(&format!("zygote: no launch for {idle} s; template exits"));
                for ext in ["sock", "pid", "used"] {
                    let _ = std::fs::remove_file(format!("{base}.{ext}"));
                }
                super::exit(0);
            }
            let _ = &mut pfd;
        }
        let Ok((stream, _)) = listener.accept() else {
            continue;
        };
        let _ = std::fs::write(format!("{base}.used"), "");
        let (data, fds) = match recv_fds(stream.as_raw_fd()) {
            Ok(x) => x,
            Err(_) => continue,
        };
        let before = super::prof::now_ns();
        let pid = unsafe { fork() };
        if pid == 0 {
            FORK_NS.store(super::prof::now_ns() - before, Ordering::Relaxed);
        }
        if pid < 0 {
            let mut s = &stream;
            let _ = writeln!(s, "error fork: {}", std::io::Error::last_os_error());
            for f in fds {
                unsafe { close(f) };
            }
            continue;
        }
        if pid == 0 {
            drop(listener);
            child(stream, parse_request(&data), &fds);
            return;
        }
        for f in fds {
            unsafe { close(f) };
        }
        drop(stream);
    }
}

fn step(s: &str) {
    if std::env::var_os("SABLE_ZYGOTE_DEBUG").is_some() {
        sys::write_all(2, format!("[zygote child] {s}\n").as_bytes());
    }
}

fn child(stream: UnixStream, r: Request, fds: &[i32]) {
    let me = unsafe { sys::getpid() };
    step("start");
    // the profiling clock and options first: everything below is launch time
    unsafe {
        if r.timing {
            std::env::set_var("SABLE_TIMING", "1");
        } else {
            std::env::remove_var("SABLE_TIMING");
        }
        match &r.profile {
            Some(p) => std::env::set_var("SABLE_PROFILE", p),
            None => std::env::remove_var("SABLE_PROFILE"),
        }
    }
    step("clock");
    super::prof::start();
    super::prof::arm();
    for (i, &f) in fds.iter().take(3).enumerate() {
        unsafe {
            dup2(f, i as i32);
            close(f);
        }
    }
    if let Some(d) = &r.cwd {
        let _ = std::env::set_current_dir(d);
    }
    if let Some(h) = &r.home {
        set_home(h);
    }
    step("threads");
    super::thread::after_fork();
    super::prefetch::after_fork();
    step("pid");
    reset_pid_cache();
    step("environment");
    if let Some(t0) = &r.t0_us {
        rewrite_guest_env("SABLE_T0_US", t0);
    }
    step("options");
    {
        let mut g = super::agent::OPTIONS.lock().unwrap();
        {
            let o = g.get_or_insert_with(|| super::agent::Options {
                slots: 4,
                ..Default::default()
            });
            o.ring = r.ring.clone();
            o.notify = r.notify.clone();
            o.frames = r.frames.clone();
            o.input = r.input.clone();
            if let Some(s) = r.slots {
                o.slots = s;
            }
        }
    }
    if let Some(secs) = r.exit_after {
        super::thread::spawn_host("exit-after", move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            log(&format!("SABLE_EXIT_AFTER: stopping after {secs}s"));
            super::exit(124)
        });
    }
    step("connection");
    let fd = stream.into_raw_fd();
    CONN.store(fd, Ordering::SeqCst);
    step("sandbox");
    if let Err(e) = crate::confine::sim::child() {
        log(&format!("zygote: sandbox: {e}"));
        super::exit(126);
    }
    let mut s = unsafe { std::fs::File::from_raw_fd(libc_dup(fd)) };
    let _ = writeln!(s, "pid {me}");
    if let Some(broker) = r.broker {
        unsafe {
            std::env::set_var("SABLE_DAEMON_SOCK", broker);
        }
        let mut version = [0; 4];
        if s.read_exact(&mut version).is_err() {
            super::exit(125);
        }
        super::mach::set_pid_version(u32::from_le_bytes(version));
    }
    // the client went away: so does this launch
    super::thread::spawn_host("zygote-client", move || {
        let mut b = [0u8; 64];
        loop {
            match s.read(&mut b) {
                Ok(0) | Err(_) => {
                    CONN.store(-1, Ordering::SeqCst);
                    super::exit(143)
                }
                Ok(_) => {}
            }
        }
    });
    super::prof::mark(&format!(
        "zygote: forked (fork took {:.1} ms)",
        FORK_NS.load(Ordering::Relaxed) as f64 / 1e6
    ));
}

fn libc_dup(fd: i32) -> i32 {
    unsafe { sys::raw(sys::nr::DUP, [fd as u64, 0, 0, 0, 0, 0]) as i32 }
}

/// Before `_exit` in a child: tell the client the status.
pub fn report_exit(code: i32) {
    let fd = CONN.swap(-1, Ordering::SeqCst);
    if fd >= 0 {
        let line = format!("exit {code}\n");
        sys::write_all(fd, line.as_bytes());
    }
}

/// Clear libsystem_kernel's cached pid (`int __current_pid`), as Darwin's
/// fork-child path does, so the next `getpid` asks the kernel again.
fn reset_pid_cache() {
    match find_symbol("/libsystem_kernel.dylib", "__current_pid") {
        Some(a) => super::wr32(a, 0),
        None => log("zygote: __current_pid not found; the guest keeps the template's pid"),
    }
}

/// Address of a defined symbol (its Mach-O name, with the leading `_`) of a
/// mapped image (by path suffix), from the image's own LC_SYMTAB in memory.
pub fn find_symbol(suffix: &str, name: &str) -> Option<u64> {
    let starts: Vec<u64> = {
        let space = super::mem::SPACE.lock().unwrap();
        space
            .regions
            .iter()
            .filter(|(_, r)| {
                r.path
                    .as_deref()
                    .is_some_and(|p| image_path_matches(p, suffix))
            })
            .map(|(a, _)| *a)
            .collect()
    };
    // the mapping that starts with the header; probe without faulting
    // (a reservation may share the path and be inaccessible)
    let header = *starts
        .iter()
        .find(|&&a| safe_read32(a) == Some(0xfeed_facf))?;
    symbol_in_image(header, name)
}

/// Address of a defined symbol of the mapped Mach-O image whose header is at
/// `header`, from its LC_SYMTAB in memory.
pub fn symbol_in_image(header: u64, name: &str) -> Option<u64> {
    if safe_read32(header) != Some(0xfeed_facf) {
        return None;
    }
    let ncmds = super::rd32(header + 16);
    let mut o = header + 32;
    let (mut text_vm, mut le) = (None, None);
    let mut symtab = None;
    for _ in 0..ncmds {
        let cmd = super::rd32(o);
        let size = super::rd32(o + 4) as u64;
        if cmd == 0x19 {
            let seg = super::rd_bytes(o + 8, 16);
            let vm = super::rd64(o + 24);
            let fileoff = super::rd64(o + 40);
            if seg.starts_with(b"__TEXT\0") {
                text_vm = Some(vm);
            }
            if seg.starts_with(b"__LINKEDIT\0") {
                le = Some((vm, fileoff));
            }
        }
        if cmd == 2 {
            symtab = Some((
                super::rd32(o + 8) as u64,
                super::rd32(o + 12) as u64,
                super::rd32(o + 16) as u64,
            ));
        }
        o += size;
    }
    let slide = header - text_vm?;
    let (le_vm, le_off) = le?;
    let (symoff, nsyms, stroff) = symtab?;
    let at = |off: u64| le_vm + slide + off - le_off;
    for i in 0..nsyms {
        let e = at(symoff) + i * 16;
        let strx = super::rd32(e) as u64;
        let ntype = super::rd_bytes(e + 4, 1)[0];
        if ntype & 0x0e != 0x0e {
            continue; // not defined in a section
        }
        if super::read_cstr(at(stroff) + strx) == name {
            return Some(super::rd64(e + 8) + slide);
        }
    }
    None
}

/// A mapping's file is the image named by `suffix`: a file path, or one of
/// Sable's embedded host libraries, whose memfd reads back as
/// `/memfd:sable-NAME (deleted)` (darwin/hostlibs.rs).
fn image_path_matches(path: &str, suffix: &str) -> bool {
    path.ends_with(suffix)
        || path
            .strip_prefix("/memfd:sable-")
            .and_then(|p| p.strip_suffix(" (deleted)"))
            .is_some_and(|name| suffix.strip_prefix('/') == Some(name))
}

/// Read a u32 that may be unmapped: `write` from it into a pipe fails with
/// EFAULT instead of faulting. (Not process_vm_readv: the sandbox's seccomp
/// filter refuses it, since it could name another process.)
pub fn safe_read32(addr: u64) -> Option<u32> {
    let mut p = [0i32; 2];
    if unsafe {
        sys::raw(
            sys::nr::PIPE2,
            [p.as_mut_ptr() as u64, 0o2000000, 0, 0, 0, 0],
        )
    } != 0
    {
        return None;
    }
    let mut v = 0u32;
    let ok = unsafe { sys::raw(sys::nr::WRITE, [p[1] as u64, addr, 4, 0, 0, 0]) } == 4
        && unsafe {
            sys::raw(
                sys::nr::READ,
                [p[0] as u64, &mut v as *mut u32 as u64, 4, 0, 0, 0],
            )
        } == 4;
    unsafe {
        close(p[0]);
        close(p[1]);
    }
    ok.then_some(v)
}

/// Overwrite `NAME=value` in the guest's environment strings, in place (the
/// new value must not be longer; it is left-padded with zeros, which keeps a
/// number's value).
fn rewrite_guest_env(name: &str, value: &str) {
    let prefix = format!("{name}=");
    for &(addr, len) in super::loader::ENV_STRINGS.lock().unwrap().iter() {
        let s = super::rd_bytes(addr, len);
        if !s.starts_with(prefix.as_bytes()) {
            continue;
        }
        let room = len - prefix.len();
        if value.len() > room {
            log(&format!("zygote: {name} value too long to rewrite"));
            return;
        }
        let v = format!("{value:0>room$}");
        super::wr_bytes(addr + prefix.len() as u64, v.as_bytes());
    }
}

/// This launch's data container: Sable's own SABLE_SIM_HOME (the sandbox
/// and the agent's files use it) and the guest's HOME and friends.
fn set_home(h: &str) {
    unsafe { std::env::set_var("SABLE_SIM_HOME", h) };
    let _ = std::fs::create_dir_all(format!("{h}/tmp"));
    for k in PER_LAUNCH_ENV {
        let v = if *k == "TMPDIR" {
            format!("{h}/tmp/")
        } else {
            h.to_string()
        };
        set_guest_env(k, &v);
    }
}

/// Replace `NAME=...` in the guest's environment strings in place with a new
/// value of any length up to the string's room (the rest is zeroed).
fn set_guest_env(name: &str, value: &str) {
    let prefix = format!("{name}=");
    for &(addr, room) in super::loader::ENV_STRINGS.lock().unwrap().iter() {
        if !super::rd_bytes(addr, prefix.len().min(room)).starts_with(prefix.as_bytes()) {
            continue;
        }
        if prefix.len() + value.len() > room {
            log(&format!(
                "zygote: {name} ({} bytes) does not fit the template's {} bytes; the launch keeps the template's value",
                value.len(),
                room - prefix.len()
            ));
            return;
        }
        let mut b = value.as_bytes().to_vec();
        b.resize(room - prefix.len() + 1, 0);
        super::wr_bytes(addr + prefix.len() as u64, &b);
    }
}

/// A template's files next to its socket: `KEY.pid`, `KEY.used` (touched on
/// every launch), `KEY.log`, `KEY.lock`.
fn base_of(sock: &str) -> &str {
    sock.strip_suffix(".sock").unwrap_or(sock)
}

/// Seconds a template waits for a launch before it exits
/// (SABLE_ZYGOTE_IDLE, default 1800; 0 waits forever).
fn idle_secs() -> u64 {
    std::env::var("SABLE_ZYGOTE_IDLE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1800)
}

/// What a parked template costs (kB): its private dirty pages, from
/// smaps_rollup. Not USS: once its children exit, a template is the only
/// process mapping the shared-cache pages it touched, which then count as
/// private, but stopping it would not free them (they stay in the page cache).
fn parked_kb(pid: i32) -> Option<u64> {
    let t = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let field = |k: &str| {
        t.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    Some(field("Private_Dirty:"))
}

/// Keep the parked templates in DIR under SABLE_ZYGOTE_MAX_MB of private
/// dirty memory (default 512): stop the least recently used ones, never `keep`,
/// and clear the files of templates that are gone.
pub fn collect(dir: &str, keep: &str) {
    let max_kb = std::env::var("SABLE_ZYGOTE_MAX_MB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(512)
        * 1024;
    let mut live: Vec<(std::time::SystemTime, String, i32, u64)> = vec![];
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(k) = name.strip_suffix(".pid") else {
            continue;
        };
        let base = format!("{dir}/{k}");
        let pid: i32 = std::fs::read_to_string(format!("{base}.pid"))
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let alive = pid > 0
            && std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|c| c.windows(14).any(|w| w == b"--zygote-serve"));
        if !alive {
            for ext in ["sock", "pid", "used", "lock"] {
                let _ = std::fs::remove_file(format!("{base}.{ext}"));
            }
            continue;
        }
        let used = std::fs::metadata(format!("{base}.used"))
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        live.push((used, k.to_string(), pid, parked_kb(pid).unwrap_or(0)));
    }
    let mut total: u64 = live.iter().map(|l| l.3).sum();
    live.sort();
    for (_, k, pid, kb) in live {
        if total <= max_kb {
            break;
        }
        if k == keep {
            continue;
        }
        unsafe { kill(pid, 15) };
        total = total.saturating_sub(kb);
        let base = format!("{dir}/{k}");
        for ext in ["sock", "pid", "used"] {
            let _ = std::fs::remove_file(format!("{base}.{ext}"));
        }
        log(&format!(
            "zygote: stopped template {k} ({} MB private dirty) to keep parked templates under {} MB",
            kb / 1024,
            max_kb / 1024
        ));
    }
}

// ---- client ----

/// Everything that changes the process before `main`: the template key.
fn key(args: &[String]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut eat = |s: &str| {
        for b in s.bytes().chain([0u8]) {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
    };
    let stamp = |p: &str| -> String {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).map_or("-".into(), |m| {
            format!("{}:{}:{}", m.size(), m.mtime(), m.mtime_nsec())
        })
    };
    if let Ok(me) = std::env::current_exe() {
        eat(&stamp(&me.to_string_lossy()));
    }
    for a in args {
        eat(a);
        if a.starts_with('/') {
            eat(&stamp(a));
        }
    }
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            (k.starts_with("SIMCTL_CHILD_") && k != "SIMCTL_CHILD_SABLE_T0_US")
                || matches!(
                    k.as_str(),
                    "SABLE_SIM_ROOT"
                        | "SABLE_SIM_HOST_LIBS"
                        | "SABLE_SIM_CACHE"
                        | "SABLE_SECCOMP"
                        | "SABLE_SANDBOX"
                        | "SABLE_TRAP"
                        | "SABLE_CPUS"
                        | "SABLE_SANDBOX_LAUNCH_ROOT"
                        | "SABLE_NETWORK"
                        | "SABLE_USERNS"
                        | "SABLE_CGROUP"
                        | "SABLE_ALLOW_UNTESTED_RUNTIME"
                        | "SABLE_ZYGOTE_FORK_AT"
                )
        })
        .collect();
    env.sort();
    for (k, v) in env {
        eat(&k);
        eat(&v);
    }
    format!("{h:016x}")
}

static CHILD: AtomicI32 = AtomicI32::new(0);

/// ms since this process started (from /proc/self/stat's start time).
fn since_start_ms() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let start: f64 = stat
        .rsplit(')')
        .next()
        .and_then(|r| r.split_whitespace().nth(19))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let up: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|u| u.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(0.0);
    (up - start / 100.0) * 1e3
}

extern "C" fn forward(sig: i32) {
    let c = CHILD.load(Ordering::SeqCst);
    if c > 0 {
        unsafe { kill(c, sig) };
    }
}

/// `sable sim --zygote DIR [options] EXE [ARGS]`: launch through a template.
/// `template_args` are the arguments for the template (without per-launch
/// options); `launch` the per-launch `key=value` settings.
/// With `prewarm`, only make sure the template exists (build it if needed)
/// and return.
pub fn client(
    dir: &str,
    template_args: &[String],
    launch: &[(String, String)],
    prewarm: bool,
    exe: &str,
) -> i32 {
    let _ = std::fs::create_dir_all(dir);
    // the template's sandbox must allow every launch's files (confine/sim.rs)
    if let Some(r) = crate::confine::sim::launch_root(launch) {
        unsafe { std::env::set_var("SABLE_SANDBOX_LAUNCH_ROOT", r) };
    }
    let k = key(template_args);
    let sock = format!("{dir}/{k}.sock");
    let t0 = std::time::Instant::now();
    let stream = match UnixStream::connect(&sock) {
        Ok(s) => s,
        Err(_) => match start_template(dir, &k, &sock, template_args) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("sable sim: zygote: {e}");
                return 125;
            }
        },
    };
    if std::env::var("SABLE_TIMING").is_ok_and(|v| v == "1") {
        eprintln!(
            "[sable] [timing] +{:.1} ms zygote: connected",
            t0.elapsed().as_secs_f64() * 1e3
        );
    }
    collect(dir, &k);
    if prewarm {
        println!("{sock}");
        return 0;
    }
    let mut req = String::new();
    if let Ok(d) = std::env::current_dir() {
        req.push_str(&format!("cwd={}\n", d.to_string_lossy()));
    }
    for (k, v) in launch {
        req.push_str(&format!("{k}={v}\n"));
    }
    let register = launch.iter().any(|(k, _)| k == "broker");
    if register {
        let on = 1u32;
        if sys::call(
            sys::nr::SETSOCKOPT,
            [
                stream.as_raw_fd() as u64,
                1,
                16, /* SO_PASSCRED */
                &on as *const _ as u64,
                4,
                0,
            ],
        )
        .is_err()
        {
            return 125;
        }
    }
    if let Err(e) = send_fds(stream.as_raw_fd(), req.as_bytes(), &[0, 1, 2]) {
        eprintln!("sable sim: zygote: send: {e}");
        return 125;
    }
    for sig in [1, 2, 15] {
        unsafe { signal(sig, forward as *const () as usize) };
    }
    let sender = if register {
        reply_sender(&stream)
    } else {
        None
    };
    let mut lines = std::io::BufReader::new(&stream);
    let mut status = 137;
    let mut record = None;
    loop {
        let mut line = String::new();
        match std::io::BufRead::read_line(&mut lines, &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = line.trim();
        if let Some(p) = line.strip_prefix("pid ") {
            if std::env::var("SABLE_TIMING").is_ok_and(|v| v == "1") {
                eprintln!(
                    "[sable] [timing] +{:.1} ms zygote: child running (since sable sim started: {:.1} ms)",
                    t0.elapsed().as_secs_f64() * 1e3,
                    since_start_ms()
                );
            }
            let pid: i32 = p.parse().unwrap_or(0);
            if pid <= 0 || CHILD.load(Ordering::SeqCst) != 0 || (register && sender != Some(pid)) {
                break;
            }
            CHILD.store(pid, Ordering::SeqCst);
            if register {
                record = super::daemons::register_launch(pid as u32, exe);
                let version = super::daemons::start_time(pid as u32).unwrap_or(1) as u32;
                if (&stream).write_all(&version.to_le_bytes()).is_err() {
                    break;
                }
            }
            if let Ok(f) = std::env::var("SABLE_ZYGOTE_PIDFILE") {
                let _ = std::fs::write(f, format!("{pid}\n"));
            }
        } else if let Some(c) = line.strip_prefix("exit ") {
            status = c.parse().unwrap_or(1);
        } else if let Some(e) = line.strip_prefix("error ") {
            eprintln!("sable sim: zygote: {e}");
            status = 125;
        }
    }
    if let Some(path) = record {
        let _ = std::fs::remove_file(path);
    }
    status
}

/// Start a template for `key` (one at a time per key, under a lock file) and
/// connect to it once it listens.
fn start_template(dir: &str, key: &str, sock: &str, args: &[String]) -> Result<UnixStream, String> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{dir}/{key}.lock"))
        .map_err(|e| format!("{dir}: {e}"))?;
    unsafe {
        flock(lock.as_raw_fd(), 2 /* LOCK_EX */)
    };
    // another client may have started it while we waited
    if let Ok(s) = UnixStream::connect(sock) {
        return Ok(s);
    }
    let log_path = format!("{dir}/{key}.log");
    let logf = std::fs::File::create(&log_path).map_err(|e| format!("{log_path}: {e}"))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("sim").arg("--zygote-serve").arg(sock).args(args);
    cmd.stdin(std::process::Stdio::null())
        .stdout(logf.try_clone().map_err(|e| e.to_string())?)
        .stderr(logf);
    // the template outlives this client; per-launch settings are not its own
    for v in [
        "SABLE_EXIT_AFTER",
        "SABLE_WATCHDOG",
        "SABLE_PROFILE",
        "SABLE_INVENTORY",
    ] {
        cmd.env_remove(v);
    }
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        })
    };
    let mut child = cmd.spawn().map_err(|e| format!("start template: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        if let Ok(s) = UnixStream::connect(sock) {
            // reaped by nobody: the template is not our child for long
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(s);
        }
        if let Ok(Some(st)) = child.try_wait() {
            let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
            let tail: Vec<&str> = tail.lines().rev().take(15).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return Err(format!(
                "the template exited ({st}) before it was ready; its log ({log_path}) ends:\n{}",
                tail.join("\n")
            ));
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            return Err(format!(
                "the template was not ready after 300 s (log {log_path})"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
