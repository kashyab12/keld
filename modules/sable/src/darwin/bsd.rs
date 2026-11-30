//! Darwin BSD syscalls (x16 > 0) mapped onto Linux.

use super::sys::{self, nr};
use super::trap::Frame;
use super::{Ret, mem, read_cstr, thread, wr_bytes, wr32, wr64};

pub static MAIN_STACK_TOP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub const AT_FDCWD_DARWIN: u64 = (-2i64) as u64;
const AT_FDCWD_LINUX: u64 = (-100i64) as u64;

/// Linux errno -> Darwin errno.
pub fn errno(e: i32) -> i32 {
    match e {
        11 => 35,
        35 => 11,
        36 => 63,
        37 => 77,
        38 => 78,
        39 => 66,
        40 => 62,
        42 => 91,
        43 => 90,
        61 => 93,
        62 => 101,
        75 => 84,
        84 => 92,
        88 => 38,
        89 => 39,
        90 => 40,
        91 => 41,
        92 => 42,
        93 => 43,
        94 => 44,
        95 => 45,
        96 => 46,
        97 => 47,
        98 => 48,
        99 => 49,
        100 => 50,
        101 => 51,
        102 => 52,
        103 => 53,
        104 => 54,
        105 => 55,
        106 => 56,
        107 => 57,
        108 => 58,
        109 => 59,
        110 => 60,
        111 => 61,
        112 => 64,
        113 => 65,
        114 => 37,
        115 => 36,
        116 => 70,
        122 => 69,
        125 => 89,
        e if e <= 34 => e,
        _ => 5,
    }
}

fn lx(n: i64, a: [u64; 6]) -> Ret {
    match sys::call(n, a) {
        Ok(v) => Ret::Ok(v),
        Err(e) => Ret::Err(errno(e)),
    }
}

fn dirfd(fd: u64) -> u64 {
    if fd == AT_FDCWD_DARWIN || fd as i32 == -2 {
        AT_FDCWD_LINUX
    } else {
        fd
    }
}

pub fn open_flags(f: u64) -> u64 {
    let mut o = f & 3;
    for (d, l) in [
        (0x4, 0x800),                  // O_NONBLOCK
        (0x8, 0x400),                  // O_APPEND
        (0x100, sys::O_NOFOLLOW),      // O_NOFOLLOW
        (0x200, 0x40),                 // O_CREAT
        (0x400, 0x200),                // O_TRUNC
        (0x800, 0x80),                 // O_EXCL
        (0x20000, 0x100),              // O_NOCTTY
        (0x100000, sys::O_DIRECTORY),  // O_DIRECTORY
        (0x1000000, 0x80000),          // O_CLOEXEC
        (0x400000, 0x101000),          // O_SYNC
        (0x20000000, sys::O_NOFOLLOW), // O_NOFOLLOW_ANY (approximate)
    ] {
        if f & d != 0 {
            o |= l;
        }
    }
    o
}

fn open_flags_back(l: u64) -> u64 {
    let mut d = l & 3;
    for (dw, lw) in [
        (0x4, 0x800),
        (0x8, 0x400),
        (0x100, sys::O_NOFOLLOW),
        (0x100000, sys::O_DIRECTORY),
    ] {
        if l & lw != 0 {
            d |= dw;
        }
    }
    d
}

fn at_flags(f: u64) -> u64 {
    let mut o = 0;
    if f & 0x20 != 0 {
        o |= 0x100; // AT_SYMLINK_NOFOLLOW
    }
    if f & 0x40 != 0 {
        o |= 0x400; // AT_SYMLINK_FOLLOW
    }
    if f & 0x80 != 0 {
        o |= 0x200; // AT_REMOVEDIR
    }
    if f & 0x10 != 0 {
        o |= 0x200; // AT_EACCESS (faccessat only)
    }
    o
}

/// Linux `struct stat` (asm-generic, 128 bytes) -> Darwin arm64 `struct stat` (144 bytes).
fn put_stat(dst: u64, s: &[u8; 128]) {
    let u64at = |o: usize| u64::from_le_bytes(s[o..o + 8].try_into().unwrap());
    let u32at = |o: usize| u32::from_le_bytes(s[o..o + 4].try_into().unwrap());
    let mut d = [0u8; 144];
    let mut put = |o: usize, b: &[u8]| d[o..o + b.len()].copy_from_slice(b);
    put(0, &(u64at(0) as u32).to_le_bytes()); // st_dev
    put(4, &(u32at(16) as u16).to_le_bytes()); // st_mode
    put(6, &(u32at(20) as u16).to_le_bytes()); // st_nlink
    put(8, &u64at(8).to_le_bytes()); // st_ino
    put(16, &u32at(24).to_le_bytes()); // uid
    put(20, &u32at(28).to_le_bytes()); // gid
    put(24, &(u64at(32) as u32).to_le_bytes()); // rdev
    put(32, &u64at(72).to_le_bytes()); // atime
    put(40, &u64at(80).to_le_bytes());
    put(48, &u64at(88).to_le_bytes()); // mtime
    put(56, &u64at(96).to_le_bytes());
    put(64, &u64at(104).to_le_bytes()); // ctime
    put(72, &u64at(112).to_le_bytes());
    put(80, &u64at(104).to_le_bytes()); // birthtime := ctime
    put(88, &u64at(112).to_le_bytes());
    put(96, &u64at(48).to_le_bytes()); // size
    put(104, &u64at(64).to_le_bytes()); // blocks
    put(112, &u32at(56).to_le_bytes()); // blksize
    wr_bytes(dst, &d);
}

/// fchown without changing ownership on the host: the guest runs as the
/// host user, which may only "change" a file to the owner and group it
/// already has (-1 keeps one), so that succeeds and anything else is EPERM.
fn fchown(fd: u64, uid: u32, gid: u32) -> Ret {
    let mut st = [0u8; 128];
    if let Err(e) = sys::stat_generic(nr::FSTAT, [fd, 0, 0, 0, 0, 0], &mut st) {
        return Ret::Err(errno(e));
    }
    let cur_uid = u32::from_le_bytes(st[24..28].try_into().unwrap());
    let cur_gid = u32::from_le_bytes(st[28..32].try_into().unwrap());
    if (uid == u32::MAX || uid == cur_uid) && (gid == u32::MAX || gid == cur_gid) {
        Ret::Ok(0)
    } else {
        Ret::Err(1)
    }
}

fn do_stat(dfd: u64, path: u64, buf: u64, flags: u64) -> Ret {
    if path != 0 {
        super::prefetch::note_lookup(path);
    }
    let mut st = [0u8; 128];
    let p = if path == 0 { c"".as_ptr() as u64 } else { path };
    match sys::stat_generic(nr::NEWFSTATAT, [dfd, p, 0, flags, 0, 0], &mut st) {
        Ok(_) => {
            put_stat(buf, &st);
            Ret::Ok(0)
        }
        Err(e) => Ret::Err(errno(e)),
    }
}

pub fn getcwd_into(buf: u64, size: u64) -> Result<(), i32> {
    let r = sys::call(nr::GETCWD, [buf, size, 0, 0, 0, 0]);
    r.map(|_| ()).map_err(errno)
}

pub fn realpath_into(path: u64, out: u64) -> Result<(), i32> {
    let path = read_cstr(path);
    let p = std::ffi::CString::new(guest_file_path(&path).unwrap_or(path)).map_err(|_| 22)?;
    let mut tmp = vec![0u8; 4096];
    let r = unsafe { sys::realpath(p.as_ptr(), tmp.as_mut_ptr() as *mut std::ffi::c_char) };
    if r.is_null() {
        return Err(errno(sys::errno()));
    }
    let n = tmp.iter().position(|&b| b == 0).unwrap_or(0);
    let out = if out == 0 {
        mem::map_anon(None, mem::PAGE, 3, mem::PAGE, 0).map_err(|_| 12)?
    } else {
        out
    };
    wr_bytes(out, &tmp[..=n]);
    Ok(())
}

fn rlimit_resource(r: u64) -> Option<u64> {
    Some(match r & 0xfff {
        0 => 0,
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 5,
        6 => 8,
        7 => 6,
        8 => 7,
        _ => return None,
    })
}

pub fn syscall(n: u64, frame: &mut Frame) -> Ret {
    let a: [u64; 8] = std::array::from_fn(|i| frame.x(i));
    let r = absent_not_denied(n, &a, call(n, &a, frame));
    if super::TRACE.load(std::sync::atomic::Ordering::Relaxed) {
        let shown = match &r {
            Ret::Ok(v) | Ret::Raw(v) => format!("{v:#x}"),
            Ret::Ok2(x, y) => format!("{x:#x},{y:#x}"),
            Ret::Err(e) => format!("err {e}"),
            Ret::Frame => "frame".into(),
        };
        let extra = match n {
            5 | 398 | 33 | 338 | 340 | 58 | 136 | 10 => format!(" \"{}\"", read_cstr(a[0])),
            463 | 464 | 466 | 469 | 470 | 472 | 473 | 475 => format!(" \"{}\"", read_cstr(a[1])),
            274 => format!(" \"{}\"", read_cstr(a[0])),
            _ => String::new(),
        };
        super::log(&format!(
            "bsd {n} {}({:#x}, {:#x}, {:#x}, {:#x}){extra} = {shown}",
            super::names::bsd(n),
            a[0],
            a[1],
            a[2],
            a[3]
        ));
    }
    r
}

/// Resolve absolute paths used by guest frameworks. CoreFoundation, for
/// example, looks up its localization bundle by its system path.
fn guest_file_path(path: &str) -> Option<String> {
    super::hostlibs::redirect(path).or_else(|| {
        if path != "/System" && !path.starts_with("/System/") {
            return None;
        }
        let root = super::CONFIG.get()?.root.trim_end_matches('/');
        Some(format!("{root}{path}"))
    })
}

fn redirected_path(p: u64) -> Option<u64> {
    if p == 0 {
        return None;
    }
    let full = guest_file_path(&read_cstr(p))? + "\0";
    thread_local! { static BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) }; }
    Some(BUF.with(|b| {
        let mut b = b.borrow_mut();
        *b = full.into_bytes();
        b.as_ptr() as u64
    }))
}

/// The sandbox (Landlock) refuses a path outside what the guest may open
/// with EACCES, even when nothing is there; Darwin says ENOENT (or ENOTDIR)
/// for a path that does not exist (libxml2 probes /etc/xml/catalog and
/// printed "Permission denied"). A path that exists keeps EACCES.
fn absent_not_denied(n: u64, a: &[u64; 8], r: Ret) -> Ret {
    if !matches!(r, Ret::Err(13)) {
        return r;
    }
    let (dir, path) = match n {
        5 | 398 | 33 | 338 | 340 | 58 | 136 | 220 => (AT_FDCWD_LINUX, a[0]),
        463 | 464 | 466 | 469 | 470 | 473 | 475 => (dirfd(a[0]), a[1]),
        _ => return r,
    };
    if path == 0 {
        return r;
    }
    let mut st = [0u8; 256];
    match sys::call(
        nr::NEWFSTATAT,
        [dir, path, st.as_mut_ptr() as u64, 0x100, 0, 0], // AT_SYMLINK_NOFOLLOW
    ) {
        Err(2) => Ret::Err(2),
        Err(20) => Ret::Err(20),
        _ => r,
    }
}

pub fn call(n: u64, a: &[u64; 8], frame: &mut Frame) -> Ret {
    let mut a = *a;
    match n {
        5 | 398 | 33 | 338 | 340 | 58 | 220 | 216 | 345 | 441 => {
            if let Some(p) = redirected_path(a[0]) {
                a[0] = p;
            }
        }
        463 | 464 | 466 | 469 | 470 | 473 | 476 => {
            if let Some(p) = redirected_path(a[1]) {
                a[1] = p;
            }
        }
        _ => {}
    }
    let a = &a;
    let ok = |v: u64| Ret::Ok(v);
    let implemented = !matches!(n, 0);
    let r = match n {
        1 => super::exit(a[0] as i32),
        3 | 396 => lx(nr::READ, [a[0], a[1], a[2], 0, 0, 0]),
        4 | 397 => match super::net::route_write(a[0], a[1], a[2]) {
            Some(Ok(v)) => Ret::Ok(v),
            Some(Err(e)) => Ret::Err(e),
            None => lx(nr::WRITE, [a[0], a[1], a[2], 0, 0, 0]),
        },
        5 | 398 if read_cstr(a[0]) == "/dev/console" => lx(nr::DUP, [2, 0, 0, 0, 0, 0]),
        5 | 398 => {
            let r = lx(
                nr::OPENAT,
                [AT_FDCWD_LINUX, a[0], open_flags(a[1]), a[2], 0, 0],
            );
            if matches!(r, Ret::Ok(_)) {
                super::prefetch::note_open(a[0]);
            }
            r
        }
        // open_dprotected_np(path, flags, class, dpflags, mode): Linux has no
        // data protection classes; the file opens as with open(2)
        216 => lx(
            nr::OPENAT,
            [AT_FDCWD_LINUX, a[0], open_flags(a[1]), a[4], 0, 0],
        ),
        463 | 464 => {
            let r = lx(
                nr::OPENAT,
                [dirfd(a[0]), a[1], open_flags(a[2]), a[3], 0, 0],
            );
            if matches!(r, Ret::Ok(_)) {
                super::prefetch::note_open(a[1]);
            }
            r
        }
        220 => super::attrlist::getattrlist(a),
        228 => super::attrlist::fgetattrlist(a),
        476 => super::attrlist::getattrlistat(a, dirfd(a[0])),
        // change_fdguard_np(fd, guard, flags, nguard, nflags, fdflagsp): Sable
        // does not enforce guards, so changing one always succeeds
        444 => Ret::Ok(0),
        // close; guarded_close_np(fd, guard): Sable does not enforce guards
        6 | 399 | 442 => {
            if super::kq::is_kq(a[0]) {
                super::kq::close(a[0]);
            }
            super::net::route_close(a[0]);
            lx(nr::CLOSE, [a[0], 0, 0, 0, 0, 0])
        }
        // guarded_write_np(fd, guard, buf, n), guarded_pwrite_np(fd, guard, buf, n, off)
        485 => lx(nr::WRITE, [a[0], a[2], a[3], 0, 0, 0]),
        486 => lx(nr::PWRITE64, [a[0], a[2], a[3], a[4], 0, 0]),
        // utimes(path, times) / futimes(fd, times): timevals to timespecs (NULL: now)
        138 | 139 => {
            let mut ts = [0u64; 4];
            let tp = if a[1] == 0 {
                0
            } else {
                for i in 0..2 {
                    ts[i * 2] = super::rd64(a[1] + 16 * i as u64);
                    ts[i * 2 + 1] = (super::rd32(a[1] + 16 * i as u64 + 8) as u64) * 1000;
                }
                ts.as_ptr() as u64
            };
            if n == 139 {
                lx(nr::UTIMENSAT, [a[0], 0, tp, 0, 0, 0])
            } else {
                lx(nr::UTIMENSAT, [AT_FDCWD_LINUX, a[0], tp, 0, 0, 0])
            }
        }
        20 => ok(unsafe { sys::getpid() } as u64),
        39 => lx(nr::GETPPID, [0; 6]),
        24 => lx(nr::GETUID, [0; 6]),
        25 => lx(nr::GETEUID, [0; 6]),
        43 => lx(nr::GETEGID, [0; 6]),
        47 => lx(nr::GETGID, [0; 6]),
        33 => {
            super::prefetch::note_lookup(a[0]);
            lx(nr::FACCESSAT, [AT_FDCWD_LINUX, a[0], a[1], 0, 0, 0])
        }
        466 => lx(nr::FACCESSAT, [dirfd(a[0]), a[1], a[2], 0, 0, 0]),
        46 => super::signal::sigaction(a),
        48 | 329 => super::signal::sigmask(a),
        52 => super::signal::sigpending(a),
        53 => super::signal::sigaltstack(a),
        111 => super::signal::sigsuspend(a),
        184 => super::signal::sigreturn(a, frame),
        83 => super::signal::itimer(true, a),
        86 => super::signal::itimer(false, a),
        54 => ioctl(a),
        58 => lx(nr::READLINKAT, [AT_FDCWD_LINUX, a[0], a[1], a[2], 0, 0]),
        473 => lx(nr::READLINKAT, [dirfd(a[0]), a[1], a[2], a[3], 0, 0]),
        73 => match mem::unmap(a[0], a[1]) {
            Ok(()) => ok(0),
            Err(e) => Ret::Err(errno(e)),
        },
        74 => match mem::protect(a[0] & !0xfff, a[1] + (a[0] & 0xfff), a[2] as i32) {
            Ok(()) => ok(0),
            Err(e) => Ret::Err(errno(e)),
        },
        75 => ok(0),
        78 => {
            // mincore: report everything resident
            let pages = mem::round_up(a[1], mem::PAGE) / mem::PAGE;
            for i in 0..pages {
                wr_bytes(a[2] + i, &[1]);
            }
            ok(0)
        }
        92 | 406 => fcntl(a),
        95 | 408 => lx(nr::FSYNC, [a[0], 0, 0, 0, 0, 0]),
        116 => {
            let ns = sys::now_ns(0);
            if a[0] != 0 {
                wr64(a[0], ns / 1_000_000_000);
                wr32(a[0] + 8, ((ns % 1_000_000_000) / 1000) as u32);
            }
            if a[2] != 0 {
                wr64(a[2], super::commpage::abs_time());
            }
            ok(0)
        }
        117 => {
            wr_bytes(a[1], &[0u8; 144]);
            ok(0)
        }
        153 | 414 => {
            let r = lx(nr::PREAD64, [a[0], a[1], a[2], a[3], 0, 0]);
            // a view service's executable reads as a bundle (mem.rs)
            if let Ret::Ok(n) = r
                && a[3] < 16
                && n >= 16 - a[3]
                && mem::fd_path(a[0] as i32).is_some_and(|p| mem::is_in_process_service(&p))
            {
                mem::bundle_header(a[1], a[3], n);
            }
            r
        }
        154 | 415 => lx(nr::PWRITE64, [a[0], a[1], a[2], a[3], 0, 0]),
        120 | 411 => lx(nr::READV, [a[0], a[1], a[2], 0, 0, 0]),
        121 | 412 => lx(nr::WRITEV, [a[0], a[1], a[2], 0, 0, 0]),
        194 => match rlimit_resource(a[0]) {
            Some(r) => {
                let mut lim = [0u64; 2];
                match sys::call(nr::GETRLIMIT, [r, lim.as_mut_ptr() as u64, 0, 0, 0, 0]) {
                    Ok(_) => {
                        let fix = |v: u64| {
                            if v == u64::MAX {
                                0x7fff_ffff_ffff_ffff
                            } else {
                                v
                            }
                        };
                        wr64(a[1], fix(lim[0]));
                        wr64(a[1] + 8, fix(lim[1]));
                        ok(0)
                    }
                    Err(e) => Ret::Err(errno(e)),
                }
            }
            None => Ret::Err(22),
        },
        195 => ok(0),
        197 => mmap(a),
        199 => lx(nr::LSEEK, [a[0], a[1], a[2], 0, 0, 0]),
        201 => lx(nr::FTRUNCATE, [a[0], a[1], 0, 0, 0, 0]),
        202 => sysctl(a),
        274 => sysctl_by_name(&read_cstr(a[0]), a[2], a[3], a[4], a[5]),
        294 => Ret::Err(22),
        327 => ok(0),
        328 => super::signal::pthread_kill(a[0] as u32, a[1] as u32),
        331..=333 => ok(0),
        334 | 423 => thread::semwait_signal(a),
        336 => proc_info(a),
        338 => do_stat(AT_FDCWD_LINUX, a[0], a[1], 0),
        340 => do_stat(AT_FDCWD_LINUX, a[0], a[1], 0x100),
        339 => do_stat(a[0], 0, a[1], 0x1000), // AT_EMPTY_PATH
        469 | 470 => do_stat(
            dirfd(a[0]),
            a[1],
            a[2],
            at_flags(a[3]) | if a[1] == 0 { 0x1000 } else { 0 },
        ),
        344 => getdirentries64(a),
        345 | 346 => statfs64(n, a),
        347 => ok(0),
        362 => super::kq::create(),
        363 | 369 | 374 => super::kq::kevent(n, a),
        375 => super::kq::kevent_id(a),
        530 => super::kq::workloop_ctl(a),
        360 | 361 | 366 | 367 | 368 | 515 | 516 | 544 | 301 | 302 | 303 | 304 | 305 | 312 | 478
        | 443 => thread::bsd(n, a, frame),
        372 => ok(super::cur(|t| t.linux_tid) as u64),
        381 => mac_syscall(a),
        380 | 386 | 390 => Ret::Err(78),
        136 => lx(nr::MKDIRAT, [AT_FDCWD_LINUX, a[0], a[1], 0, 0, 0]),
        475 => lx(nr::MKDIRAT, [dirfd(a[0]), a[1], a[2], 0, 0, 0]),
        137 => lx(nr::UNLINKAT, [AT_FDCWD_LINUX, a[0], 0x200, 0, 0, 0]),
        10 => lx(nr::UNLINKAT, [AT_FDCWD_LINUX, a[0], 0, 0, 0, 0]),
        472 => lx(nr::UNLINKAT, [dirfd(a[0]), a[1], at_flags(a[2]), 0, 0, 0]),
        128 => lx(
            nr::RENAMEAT,
            [AT_FDCWD_LINUX, a[0], AT_FDCWD_LINUX, a[1], 0, 0],
        ),
        465 => lx(nr::RENAMEAT, [dirfd(a[0]), a[1], dirfd(a[2]), a[3], 0, 0]),
        60 => ok(0o022),
        12 => lx(nr::CHDIR, [a[0], 0, 0, 0, 0, 0]),
        13 => lx(nr::FCHDIR, [a[0], 0, 0, 0, 0, 0]),
        41 => lx(nr::DUP, [a[0], 0, 0, 0, 0, 0]),
        90 => {
            if a[0] == a[1] {
                ok(a[1])
            } else {
                lx(nr::DUP3, [a[0], a[1], 0, 0, 0, 0])
            }
        }
        42 => {
            let mut fds = [0i32; 2];
            match sys::call(nr::PIPE2, [fds.as_mut_ptr() as u64, 0, 0, 0, 0, 0]) {
                Ok(_) => Ret::Ok2(fds[0] as u64, fds[1] as u64),
                Err(e) => Ret::Err(errno(e)),
            }
        }
        15 => lx(nr::FCHMODAT, [AT_FDCWD_LINUX, a[0], a[1], 0, 0, 0]),
        124 => lx(nr::FCHMOD, [a[0], a[1], 0, 0, 0, 0]),
        123 => fchown(a[0], a[1] as u32, a[2] as u32),
        441 => {
            // guarded_open_np(path, guard, guardflags, flags, mode): an open; Sable
            // does not enforce file-descriptor guards
            lx(
                nr::OPENAT,
                [AT_FDCWD_LINUX, a[0], open_flags(a[3]), a[4], 0, 0],
            )
        }
        37 => {
            // kill(pid, sig): this process (or its group) takes Darwin
            // signals; another gets the Linux number
            let me = unsafe { sys::getpid() } as i64;
            let pid = a[0] as i32 as i64;
            if pid == me || pid == 0 {
                super::signal::kill_self(a[1] as u32)
            } else if a[1] == 0 {
                lx(nr::KILL, [a[0], 0, 0, 0, 0, 0])
            } else {
                lx(
                    nr::KILL,
                    [
                        a[0],
                        super::signal::to_linux(a[1] as u32) as u64,
                        0,
                        0,
                        0,
                        0,
                    ],
                )
            }
        }
        81 | 151 | 310 => ok(unsafe { sys::getpid() } as u64),
        147 | 82 | 183 | 181 | 182 | 23 | 126 | 127 | 96 => ok(0),
        100 => ok(0),
        500 => {
            if a[1] > 256 {
                Ret::Err(22)
            } else {
                unsafe { sys::getentropy(a[0] as *mut std::ffi::c_void, a[1] as usize) };
                ok(0)
            }
        }
        520 | 521 => {
            // terminate_with_payload(pid, ns, code, payload, size, reason, flags) / abort_with_payload(ns, code, payload, size, reason, flags)
            let reason = if n == 520 {
                read_cstr(a[5])
            } else {
                read_cstr(a[4])
            };
            super::log(&format!("{} reason: {reason}", super::names::bsd(n)));
            super::exit(134)
        }
        529 => ok(0),
        169 => csops(a, false),
        170 => csops(a, true),
        177 => Ret::Err(2),
        179 | 180 => {
            // SABLE_KDEBUG=1: log kdebug tracepoints (UIKit's and UpdateCycle's
            // signposts when their tracing defaults are on)
            static KDEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *KDEBUG.get_or_init(|| std::env::var("SABLE_KDEBUG").is_ok_and(|v| v == "1")) {
                super::log(&format!(
                    "kdebug {:#010x} {:#x} {:#x} {:#x} {:#x}",
                    a[0] as u32, a[1], a[2], a[3], a[4]
                ));
            }
            ok(0)
        }
        178 => ok(0),
        322 | 323 | 446 | 482 | 489 | 533 | 547 | 548 | 440 => ok(0),
        453 => {
            if a[0] != 0 {
                wr32(a[0], 100);
            }
            ok(0)
        }
        534 => ok(super::commpage::memsize() / 2),
        499 => work_interval_ctl(a),
        461 | 427 | 535 | 494 | 483 | 545 => Ret::Err(45),
        234 | 235 => Ret::Err(93),
        236..=239 => Ret::Err(45),
        240 | 241 => ok(0),
        93 | 407 | 394 | 395 => select(a),
        230 | 417 => lx(
            nr::PPOLL,
            [
                a[0],
                a[1],
                if (a[2] as i32) < 0 { 0 } else { ms_ts(a[2]) },
                0,
                8,
                0,
            ],
        ),
        97 | 98 | 104 | 105 | 106 | 30 | 31 | 32 | 133 | 29 | 118 | 134 | 135 | 27 | 28 | 409
        | 413 | 403 | 404 | 401 | 402 => super::socket::call(n, a),
        286 => Ret::Err(3), // gettid: no per-thread credentials assumed (ESRCH), as on a stock kernel
        186 => {
            // thread_selfcounts(type, buf, nbytes). There are no PMCs, so the
            // counters are derived from the thread's CPU time: 1 THSC_CPI
            // {instructions, cycles}; 2 adds user and system time (mach
            // ticks); 3 adds energy (nJ, 0). Returning ENOTSUP here made a
            // UIKit update loop that waits for the counters to advance spin
            // forever (SwiftUI tab switches never completed).
            let ns = super::sys::now_ns(3); // CLOCK_THREAD_CPUTIME_ID
            let cycles = ns.saturating_mul(3);
            let ticks = ns.saturating_mul(super::sys::cntfrq()) / 1_000_000_000;
            let words: &[u64] = match a[0] {
                1 => &[cycles, cycles],
                2 => &[cycles, cycles, ticks, 0],
                3 => &[cycles, cycles, ticks, 0, 0],
                _ => return Ret::Err(22),
            };
            let len = (a[2] as usize).min(words.len() * 8);
            if len < 16 {
                return Ret::Err(22);
            }
            let bytes: Vec<u8> = words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .take(len)
                .collect();
            super::wr_bytes(a[1], &bytes);
            Ret::Ok(0)
        }
        _ => {
            super::unimplemented("bsd", n as i64, super::names::bsd(n), frame);
            return Ret::Err(78);
        }
    };
    if implemented {
        super::note("bsd", n as i64, true);
    }
    r
}

fn ms_ts(ms: u64) -> u64 {
    thread_local! { static TS: std::cell::Cell<[i64; 2]> = const { std::cell::Cell::new([0, 0]) }; }
    TS.with(|t| {
        t.set([(ms / 1000) as i64, ((ms % 1000) * 1_000_000) as i64]);
        t.as_ptr() as u64
    })
}

fn select(a: &[u64; 8]) -> Ret {
    // select(nfds, r, w, e, timeval*): Darwin fd_set is the same bit layout.
    let ts = if a[4] == 0 {
        0
    } else {
        let s = super::rd64(a[4]);
        let us = super::rd32(a[4] + 8) as u64;
        ms_ts(s * 1000 + us / 1000)
    };
    // pselect6(nfds, r, w, e, ts, sigmask)
    lx(72, [a[0], a[1], a[2], a[3], ts, 0])
}

fn ioctl(a: &[u64; 8]) -> Ret {
    match a[1] as u32 {
        0x4048_7413 => {
            // TIOCGETA -> TCGETS
            let mut t = [0u8; 64];
            match sys::call(nr::IOCTL, [a[0], 0x5401, t.as_mut_ptr() as u64, 0, 0, 0]) {
                Ok(_) => {
                    wr_bytes(a[2], &[0u8; 72]);
                    Ret::Ok(0)
                }
                Err(e) => Ret::Err(errno(e)),
            }
        }
        0x4008_7468 => {
            // TIOCGWINSZ
            lx(nr::IOCTL, [a[0], 0x5413, a[2], 0, 0, 0])
        }
        0x2000_6601 => lx(nr::FCNTL, [a[0], 2, 1, 0, 0, 0]), // FIOCLEX
        0x2000_6602 => lx(nr::FCNTL, [a[0], 2, 0, 0, 0, 0]), // FIONCLEX
        0x8004_667e => {
            // FIONBIO
            let on = super::rd32(a[2]) != 0;
            let fl = sys::call(nr::FCNTL, [a[0], 3, 0, 0, 0, 0]).unwrap_or(0);
            lx(
                nr::FCNTL,
                [a[0], 4, if on { fl | 0x800 } else { fl & !0x800 }, 0, 0, 0],
            )
        }
        0x4004_667f => lx(nr::IOCTL, [a[0], 0x541B, a[2], 0, 0, 0]), // FIONREAD
        _ => Ret::Err(25),
    }
}

fn fcntl(a: &[u64; 8]) -> Ret {
    let (fd, cmd, arg) = (a[0], a[1], a[2]);
    match cmd {
        0 => lx(nr::FCNTL, [fd, 0, arg, 0, 0, 0]),
        67 => lx(nr::FCNTL, [fd, 1030, arg, 0, 0, 0]),
        1 => lx(nr::FCNTL, [fd, 1, 0, 0, 0, 0]),
        2 => lx(nr::FCNTL, [fd, 2, arg, 0, 0, 0]),
        3 => match sys::call(nr::FCNTL, [fd, 3, 0, 0, 0, 0]) {
            Ok(v) => Ret::Ok(open_flags_back(v)),
            Err(e) => Ret::Err(errno(e)),
        },
        4 => lx(nr::FCNTL, [fd, 4, open_flags(arg) & !0x80000, 0, 0, 0]),
        50 | 102 => match mem::fd_path(fd as i32) {
            Some(p) => {
                wr_bytes(arg, p.as_bytes());
                wr_bytes(arg + p.len() as u64, &[0]);
                Ret::Ok(0)
            }
            None => Ret::Err(9),
        },
        // record locks (F_GETLK/SETLK/SETLKW) and open-file-description locks
        // (F_OFD_GETLK/SETLK/SETLKW, F_OFD_SETLKWTIMEOUT without its timeout):
        // the host's own, so separate opens of a file exclude each other as on
        // XNU (SQLite relies on it)
        7..=9 | 90..=93 => flock_cmd(fd, cmd, arg),
        // F_SETCONFINED / F_GETCONFINED: descriptors are not confined here
        95 => Ret::Ok(0),
        96 => Ret::Ok(0),
        48 | 44 | 45 | 42 | 51 | 85 | 73 | 74 | 63 | 64 | 101 | 76 | 49 => Ret::Ok(0),
        // F_ADDFILESIGS_RETURN / F_ADDFILESIGS_FOR_DYLD_SIM: the kernel reports
        // the end of the signed range in fs_file_start. Sable does not
        // validate signatures; the whole file counts as covered.
        97 | 83 => {
            let mut st = [0u8; 128];
            if sys::stat_generic(nr::FSTAT, [fd, 0, 0, 0, 0, 0], &mut st).is_ok() && arg != 0 {
                wr64(arg, u64::from_le_bytes(st[48..56].try_into().unwrap()));
            }
            Ret::Ok(0)
        }
        // other code signing registration: accepted
        59 | 61 | 62 | 98 | 99 | 100 | 104 | 105 | 106 => Ret::Ok(0),
        _ => {
            super::log(&format!("fcntl: unsupported command {cmd} on fd {fd}"));
            super::note("fcntl", cmd as i64, false);
            Ret::Err(22)
        }
    }
}

/// Darwin `struct flock` {start, len, pid, type, whence} (types RD 1, UN 2,
/// WR 3) to Linux's {type, whence, start, len, pid} (RD 0, WR 1, UN 2), the
/// command run on the host, and the result written back for the GETLK forms.
fn flock_cmd(fd: u64, cmd: u64, arg: u64) -> Ret {
    let (start, len) = (super::rd64(arg), super::rd64(arg + 8));
    let d = super::rd_bytes(arg + 20, 4);
    let (dtype, whence) = (
        i16::from_le_bytes([d[0], d[1]]),
        i16::from_le_bytes([d[2], d[3]]),
    );
    let ltype: i16 = match dtype {
        1 => 0,
        3 => 1,
        2 => 2,
        _ => return Ret::Err(22),
    };
    let lcmd = match cmd {
        7 => 5,
        8 => 6,
        9 => 7,
        92 => 36,
        90 | 93 => 37,
        91 => 38,
        _ => return Ret::Err(22),
    };
    let mut l = [0u8; 32];
    l[0..2].copy_from_slice(&ltype.to_le_bytes());
    l[2..4].copy_from_slice(&whence.to_le_bytes());
    l[8..16].copy_from_slice(&start.to_le_bytes());
    l[16..24].copy_from_slice(&len.to_le_bytes());
    if let Err(e) = sys::call(nr::FCNTL, [fd, lcmd, l.as_mut_ptr() as u64, 0, 0, 0]) {
        return Ret::Err(errno(e));
    }
    if cmd == 7 || cmd == 92 {
        let t = i16::from_le_bytes([l[0], l[1]]);
        let back: i16 = match t {
            0 => 1,
            1 => 3,
            _ => 2,
        };
        super::wr64(arg, u64::from_le_bytes(l[8..16].try_into().unwrap()));
        super::wr64(arg + 8, u64::from_le_bytes(l[16..24].try_into().unwrap()));
        super::wr32(arg + 16, u32::from_le_bytes(l[24..28].try_into().unwrap()));
        let mut tw = back.to_le_bytes().to_vec();
        tw.extend_from_slice(&l[2..4]);
        wr_bytes(arg + 20, &tw);
    }
    Ret::Ok(0)
}

fn mmap(a: &[u64; 8]) -> Ret {
    let (addr, len, prot, flags, fd, off) = (a[0], a[1], a[2] as i32, a[3], a[4] as i32, a[5]);
    if len == 0 {
        return Ret::Err(22);
    }
    let fixed = flags & 0x10 != 0;
    let anon = flags & 0x1000 != 0;
    let shared = flags & 1 != 0;
    let want = if fixed { Some(addr) } else { None };
    let r = if anon {
        mem::map_anon(
            want,
            len,
            prot,
            mem::PAGE,
            if fd > 0 { (fd as u32) >> 24 } else { 0 },
        )
    } else {
        mem::map_file(want, len, prot, shared, fd, off)
    };
    match r {
        Ok(v) => Ret::Ok(v),
        Err(e) => Ret::Err(errno(e)),
    }
}

fn getdirentries64(a: &[u64; 8]) -> Ret {
    let (fd, buf, size, posp) = (a[0], a[1], a[2] as usize, a[3]);
    let mut tmp = vec![0u8; size.min(65536)];
    // Each Darwin record is at most 8 bytes larger than... reserve room by reading half.
    let want = (size / 2).max(512).min(tmp.len());
    let n = match sys::call(
        nr::GETDENTS64,
        [fd, tmp.as_mut_ptr() as u64, want as u64, 0, 0, 0],
    ) {
        Ok(n) => n as usize,
        Err(e) => return Ret::Err(errno(e)),
    };
    let mut out = 0usize;
    let mut i = 0usize;
    let mut last_off = 0u64;
    while i < n {
        let ino = u64::from_le_bytes(tmp[i..i + 8].try_into().unwrap());
        let off = u64::from_le_bytes(tmp[i + 8..i + 16].try_into().unwrap());
        let reclen = u16::from_le_bytes(tmp[i + 16..i + 18].try_into().unwrap()) as usize;
        let typ = tmp[i + 18];
        let name = &tmp[i + 19..i + reclen];
        let nlen = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        let dreclen = (21 + nlen + 1 + 7) & !7;
        if out + dreclen > size {
            // rewind so the rest is read next time
            let _ = sys::call(nr::LSEEK, [fd, last_off, 0, 0, 0, 0]);
            break;
        }
        let mut rec = vec![0u8; dreclen];
        rec[0..8].copy_from_slice(&ino.to_le_bytes());
        rec[8..16].copy_from_slice(&off.to_le_bytes());
        rec[16..18].copy_from_slice(&(dreclen as u16).to_le_bytes());
        rec[18..20].copy_from_slice(&(nlen as u16).to_le_bytes());
        rec[20] = typ;
        rec[21..21 + nlen].copy_from_slice(&name[..nlen]);
        wr_bytes(buf + out as u64, &rec);
        out += dreclen;
        last_off = off;
        i += reclen;
    }
    if posp != 0 {
        wr64(posp, last_off);
    }
    Ret::Ok(out as u64)
}

fn statfs64(n: u64, a: &[u64; 8]) -> Ret {
    // Linux statfs (aarch64): type, bsize, blocks, bfree, bavail, files, ffree, fsid, namelen, frsize, flags
    let mut s = [0u64; 16];
    let r = if n == 345 {
        sys::call(nr::STATFS, [a[0], s.as_mut_ptr() as u64, 0, 0, 0, 0])
    } else {
        sys::call(nr::FSTATFS, [a[0], s.as_mut_ptr() as u64, 0, 0, 0, 0])
    };
    if let Err(e) = r {
        return Ret::Err(errno(e));
    }
    // Darwin struct statfs (64-bit inode): 2168 bytes
    let mut d = vec![0u8; 2168];
    d[0..4].copy_from_slice(&(s[1] as u32).to_le_bytes()); // f_bsize
    d[4..8].copy_from_slice(&(s[1] as u32).to_le_bytes()); // f_iosize
    d[8..16].copy_from_slice(&s[2].to_le_bytes());
    d[16..24].copy_from_slice(&s[3].to_le_bytes());
    d[24..32].copy_from_slice(&s[4].to_le_bytes());
    d[32..40].copy_from_slice(&s[5].to_le_bytes());
    d[40..48].copy_from_slice(&s[6].to_le_bytes());
    // f_fsid 48, f_owner 56, f_type 60, f_flags 64, f_fssubtype 68,
    // f_fstypename[16] 72, f_mntonname[1024] 88, f_mntfromname[1024] 1112.
    // Reported as a local, journaled APFS volume, as an iOS app's data
    // volume is: SQLite picks its locking style (and so whether WAL's
    // shared memory works) from f_fstypename.
    d[48..56].copy_from_slice(&s[7].to_le_bytes()); // f_fsid
    d[60..64].copy_from_slice(&0x1a_u32.to_le_bytes()); // f_type
    d[64..68].copy_from_slice(&(0x1000_u32 | 0x0080_0000).to_le_bytes()); // MNT_LOCAL | MNT_JOURNALED
    d[72..76].copy_from_slice(b"apfs");
    d[88..89].copy_from_slice(b"/");
    d[1112..1124].copy_from_slice(b"/dev/disk1s1");
    wr_bytes(a[1], &d);
    Ret::Ok(0)
}

fn csops(a: &[u64; 8], by_token: bool) -> Ret {
    // csops(pid, ops, addr, size) / csops_audittoken(pid, ops, addr, size, token)
    let (pid, ops, addr, size) = (a[0] as u32, a[1], a[2], a[3]);
    let me = unsafe { sys::getpid() } as u32;
    let peer = if pid != 0 && pid != me {
        super::daemons::peer(pid)
    } else {
        None
    };
    if pid != me && pid != 0 && peer.is_none() {
        return Ret::Err(3);
    }
    if addr == 0 && size != 0 {
        return Ret::Err(14);
    }
    if by_token && let Some(p) = &peer {
        if a[4] == 0 {
            return Ret::Err(22);
        }
        if super::rd32(a[4] + 20) != pid || super::rd32(a[4] + 28) != p.token[7] {
            return Ret::Err(3);
        }
    }
    let identity = || match &peer {
        Some(p) => &p.identity,
        None => super::codesign::own(),
    };
    match ops {
        0 => {
            if size < 4 {
                return Ret::Err(34);
            }
            wr32(addr, 0x0000_0001 | 0x0000_0002 | 0x0000_0004 | 0x2000_0000);
            Ret::Ok(0)
        }
        5 => {
            let Some(hash) = &identity().cdhash else {
                return Ret::Err(22);
            };
            if size < hash.len() as u64 {
                return Ret::Err(34);
            }
            wr_bytes(addr, hash);
            Ret::Ok(0)
        }
        7 => {
            let xml = peer.as_ref().map_or(ENTITLEMENTS.as_bytes(), |p| {
                p.identity.entitlements.as_slice()
            });
            let mut blob = 0xfade_7171u32.to_be_bytes().to_vec();
            blob.extend_from_slice(&((8 + xml.len()) as u32).to_be_bytes());
            blob.extend_from_slice(xml);
            csops_put(addr, size, &blob)
        }
        11 if !identity().identifier.is_empty() => csops_put(
            addr,
            size,
            &super::codesign::identity_blob(&identity().identifier),
        ),
        _ => Ret::Err(22),
    }
}

/// The entitlements Sable's process holds. Only one, which describes Sable
/// as it is: no logd or diagnosticd runs, so os_log must not use Mach ports.
/// Without it libsystem_trace builds an XPC pipe and looks up
/// com.apple.diagnosticd on every log message (hundreds per launch), and
/// every lookup fails.
const ENTITLEMENTS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    "<plist version=\"1.0\">\n<dict>\n",
    "\t<key>com.apple.private.disable-log-mach-ports</key>\n\t<true/>\n",
    "</dict>\n</plist>\n"
);

/// CS_OPS_ENTITLEMENTS_BLOB: a CSMAGIC_EMBEDDED_ENTITLEMENTS blob (big-endian
/// magic 0xfade7171 and length, then the XML plist). A buffer too small for
/// it gets the 8-byte header and ERANGE, as from XNU.
fn csops_put(addr: u64, size: u64, blob: &[u8]) -> Ret {
    if (size as usize) < blob.len() {
        if size >= 8 {
            wr_bytes(addr, &blob[..8]);
        }
        return Ret::Err(34);
    }
    wr_bytes(addr, blob);
    Ret::Ok(0)
}

fn proc_info(a: &[u64; 8]) -> Ret {
    // proc_info(callnum, pid, flavor, arg, buffer, buffersize)
    let (call, flavor, buf, size) = (a[0], a[2], a[4], a[5] as usize);
    let me = unsafe { sys::getpid() } as u32;
    let pid = match a[1] as u32 {
        0 => me,
        pid => pid,
    };
    let peer = (pid != me).then(|| super::daemons::peer(pid)).flatten();
    if call == 2 && pid != me && peer.is_none() {
        return Ret::Err(3);
    }
    let exe_path = || {
        peer.as_ref()
            .map_or_else(|| super::config().exe.clone(), |p| p.exe.clone())
    };
    let put = |bytes: &[u8]| -> Ret {
        if size < bytes.len() {
            return Ret::Err(12);
        }
        wr_bytes(buf, bytes);
        Ret::Ok(bytes.len() as u64)
    };
    let comm = || {
        let exe = exe_path().rsplit('/').next().unwrap_or("").to_string();
        let mut c = [0u8; 16];
        let n = exe.len().min(15);
        c[..n].copy_from_slice(&exe.as_bytes()[..n]);
        (c, exe)
    };
    match (call, flavor) {
        (2, 11) => {
            // PROC_PIDPATHINFO
            let p = exe_path();
            let p = std::fs::canonicalize(&p)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(p);
            let mut v = p.into_bytes();
            v.push(0);
            let n = v.len() - 1;
            put(&v).map_len(n)
        }
        (2, 17) => {
            // PROC_PIDUNIQIDENTIFIERINFO: uuid[16], uniqueid, puniqueid, idversion, orig_ppidversion, reserved
            let mut d = vec![0u8; 56];
            d[16..24].copy_from_slice(&(0x5ab1_0000u64 + pid as u64).to_le_bytes());
            d[24..32].copy_from_slice(&1u64.to_le_bytes());
            d[32..36].copy_from_slice(
                &peer
                    .as_ref()
                    .map_or_else(super::mach::pid_version, |p| p.token[7])
                    .to_le_bytes(),
            );
            put(&d)
        }
        (2, 13) => {
            // PROC_PIDT_SHORTBSDINFO: pid, ppid, pgid, status, comm[16], flags, uid, gid, ruid, rgid, svuid, svgid, rfu
            let mut d = vec![0u8; 64];
            d[0..4].copy_from_slice(&pid.to_le_bytes());
            d[4..8].copy_from_slice(&1u32.to_le_bytes());
            d[8..12].copy_from_slice(&pid.to_le_bytes());
            d[12..16].copy_from_slice(&2u32.to_le_bytes()); // SRUN
            d[16..32].copy_from_slice(&comm().0);
            put(&d)
        }
        (2, 3) => {
            // PROC_PIDTBSDINFO (struct proc_bsdinfo, 136 bytes)
            let mut d = vec![0u8; 136];
            d[4..8].copy_from_slice(&2u32.to_le_bytes()); // status
            d[12..16].copy_from_slice(&pid.to_le_bytes());
            d[16..20].copy_from_slice(&1u32.to_le_bytes()); // ppid
            let (c, exe) = comm();
            d[48..64].copy_from_slice(&c);
            let n = exe.len().min(31);
            d[64..64 + n].copy_from_slice(&exe.as_bytes()[..n]);
            put(&d)
        }
        (2, 4) => put(&[0u8; 96]),            // PROC_PIDTASKINFO
        (2, 30) => put(&7u32.to_le_bytes()),  // PROC_PIDPLATFORMINFO: PLATFORM_IOSSIMULATOR
        (5, 2) if size >= 64 => Ret::Err(63), // ENAMETOOLONG: MAXTHREADNAMESIZE
        (5, 2) => {
            // PROC_INFO_CALL_SETCONTROL / PROC_SELFSET_THREADNAME: name the host thread too
            let name = super::read_cstr(buf);
            let mut n: Vec<u8> = name.bytes().take(15).collect();
            n.push(0);
            unsafe { sys::prctl(15, n.as_ptr() as u64, 0u64, 0u64, 0u64) };
            Ret::Ok(0)
        }
        _ => {
            super::note("proc_info", ((call << 16) | flavor) as i64, false);
            super::log(&format!(
                "proc_info: unsupported call {call} flavor {flavor}"
            ));
            Ret::Err(45)
        }
    }
}

trait MapLen {
    fn map_len(self, n: usize) -> Ret;
}
impl MapLen for Ret {
    fn map_len(self, n: usize) -> Ret {
        match self {
            Ret::Ok(_) => Ret::Ok(n as u64),
            r => r,
        }
    }
}

/// sysctl names Sable answers. Values follow what an Apple-silicon Mac host
/// reports to a simulator process.
enum Val {
    Int(i32),
    Quad(u64),
    Str(String),
    Bytes(Vec<u8>),
}

fn by_name(name: &str) -> Option<Val> {
    let n = super::commpage::ncpus() as i32;
    Some(match name {
        "kern.ostype" => Val::Str("Darwin".into()),
        "kern.osrelease" => Val::Str("25.2.0".into()),
        "kern.osrevision" => Val::Int(199506),
        "kern.version" => {
            Val::Str("Darwin Kernel Version 25.2.0: Sable; root:xnu/RELEASE_ARM64".into())
        }
        "kern.osversion" => Val::Str("25C56".into()),
        "kern.osproductversion" => Val::Str("26.2".into()),
        "kern.hostname" => Val::Str("sable".into()),
        "kern.argmax" => Val::Int(1 << 20),
        "kern.maxproc" | "kern.maxprocperuid" => Val::Int(4000),
        "kern.maxfiles" | "kern.maxfilesperproc" => Val::Int(245760),
        "kern.boottime" => {
            let us = super::commpage::abs_time();
            let _ = us;
            let real = sys::now_ns(0) - sys::now_ns(7);
            let mut b = Vec::new();
            b.extend((real / 1_000_000_000).to_le_bytes());
            b.extend(((real % 1_000_000_000) / 1000).to_le_bytes());
            Val::Bytes(b)
        }
        "kern.usrstack64" => Val::Quad(MAIN_STACK_TOP.load(std::sync::atomic::Ordering::Relaxed)),
        "kern.usrstack" => Val::Quad(MAIN_STACK_TOP.load(std::sync::atomic::Ordering::Relaxed)),
        "kern.secure_kernel"
        | "kern.development"
        | "kern.hv_vmm_present"
        | "sysctl.proc_translated" => Val::Int(0),
        "kern.bootargs" => Val::Str(String::new()),
        "kern.num_tasks" | "kern.num_threads" => Val::Int(10000),
        "hw.machine" => Val::Str("arm64".into()),
        "hw.model" => Val::Str("Mac15,9".into()),
        "hw.ncpu"
        | "hw.activecpu"
        | "hw.logicalcpu"
        | "hw.logicalcpu_max"
        | "hw.physicalcpu"
        | "hw.physicalcpu_max"
        | "hw.perflevel0.logicalcpu"
        | "hw.perflevel0.physicalcpu"
        | "hw.perflevel0.logicalcpu_max"
        | "hw.perflevel0.physicalcpu_max" => Val::Int(n),
        "hw.nperflevels" => Val::Int(1),
        "hw.byteorder" => Val::Int(1234),
        "hw.memsize" | "hw.memsize_usable" => Val::Quad(super::commpage::memsize()),
        "hw.physmem" | "hw.usermem" => Val::Int(i32::MAX),
        "hw.pagesize" | "hw.pagesize32" | "vm.pagesize" => Val::Quad(0x4000),
        "hw.cachelinesize" => Val::Quad(64),
        "hw.l1icachesize" => Val::Quad(192 * 1024),
        "hw.l1dcachesize" => Val::Quad(128 * 1024),
        "hw.l2cachesize" => Val::Quad(16 << 20),
        "hw.tbfrequency" => Val::Quad(sys::cntfrq()),
        "hw.cpufrequency" | "hw.cpufrequency_max" => Val::Quad(3_200_000_000),
        "hw.cputype" => Val::Int(0x0100_000c),
        "hw.cpusubtype" => Val::Int(2),
        "hw.cpu64bit_capable" => Val::Int(1),
        "hw.cpufamily" => Val::Int(0xfa33415eu32 as i32),
        "hw.packages" => Val::Int(1),
        "machdep.cpu.brand_string" => Val::Str("Apple M3 Max (Sable)".into()),
        "machdep.cpu.core_count" | "machdep.cpu.thread_count" => Val::Int(n),
        "machdep.virtual_address_size" => Val::Int(47),
        "vm.overcommit" | "vm.footprint_suspend" => Val::Int(0),
        "security.mac.lockdown_mode_state" => Val::Int(0),
        "kern.willshutdown" => Val::Int(0),
        _ if name.starts_with("hw.optional.") => {
            let f = &name["hw.optional.".len()..];
            let on = matches!(
                f,
                "neon"
                    | "neon_hpfp"
                    | "neon_fp16"
                    | "floatingpoint"
                    | "armv8_crc32"
                    | "armv8_1_atomics"
                    | "arm.FEAT_LSE"
                    | "arm.FEAT_CRC32"
                    | "arm.FEAT_FP16"
                    | "arm.FEAT_AES"
                    | "arm.FEAT_SHA1"
                    | "arm.FEAT_SHA256"
                    | "arm.FEAT_PMULL"
                    | "arm64"
                    | "AdvSIMD"
                    | "AdvSIMD_HPFPCvt"
                    | "arm.AdvSIMD"
                    | "arm.AdvSIMD_HPFPCvt"
                    | "arm.FEAT_FHM"
                    | "arm.FEAT_DotProd"
                    | "arm.FEAT_RDM"
                    | "arm.FEAT_LRCPC"
                    | "arm.FEAT_LRCPC2"
                    | "arm.FEAT_JSCVT"
                    | "arm.FEAT_FCMA"
            );
            Val::Int(on as i32)
        }
        _ => return None,
    })
}

const MIB_NAMES: &[(&[u32], &str)] = &[
    (&[1, 1], "kern.ostype"),
    (&[1, 2], "kern.osrelease"),
    (&[1, 3], "kern.osrevision"),
    (&[1, 4], "kern.version"),
    (&[1, 6], "kern.maxproc"),
    (&[1, 7], "kern.maxfiles"),
    (&[1, 8], "kern.argmax"),
    (&[1, 10], "kern.hostname"),
    (&[1, 21], "kern.boottime"),
    (&[1, 59], "kern.usrstack64"),
    (&[1, 35], "kern.usrstack"),
    (&[1, 65], "kern.osversion"),
    (&[6, 1], "hw.machine"),
    (&[6, 2], "hw.model"),
    (&[6, 3], "hw.ncpu"),
    (&[6, 4], "hw.byteorder"),
    (&[6, 5], "hw.physmem"),
    (&[6, 7], "hw.pagesize"),
    (&[6, 24], "hw.memsize"),
    (&[6, 25], "hw.activecpu"),
    (&[6, 6], "hw.usermem"),
];

static OIDS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn sysctl_out(v: Option<Val>, oldp: u64, oldlenp: u64, name: &str) -> Ret {
    let Some(v) = v else {
        crate::trace!("sysctl {name}: unknown");
        super::note("sysctl-unknown", 0, false);
        if super::TRACE.load(std::sync::atomic::Ordering::Relaxed)
            || std::env::var("SABLE_LOG_SYSCTL").is_ok()
        {
            super::log(&format!("sysctl: unknown name {name}"));
        }
        return Ret::Err(2);
    };
    let numeric = matches!(v, Val::Int(_) | Val::Quad(_));
    let bytes = match v {
        Val::Int(i) => i.to_le_bytes().to_vec(),
        Val::Quad(q) => q.to_le_bytes().to_vec(),
        Val::Str(s) => {
            let mut b = s.into_bytes();
            b.push(0);
            b
        }
        Val::Bytes(b) => b,
    };
    if oldlenp == 0 {
        return Ret::Ok(0);
    }
    let cap = super::rd64(oldlenp) as usize;
    if oldp == 0 {
        wr64(oldlenp, bytes.len() as u64);
        return Ret::Ok(0);
    }
    // ints asked as 8 bytes: widen; 64-bit numbers asked as an int: narrow
    // when the value fits, as XNU's sysctl_io_number does (getpagesize asks
    // for hw.pagesize as an int)
    let bytes = if bytes.len() == 4 && cap == 8 {
        let v = i32::from_le_bytes(bytes[..4].try_into().unwrap()) as i64;
        v.to_le_bytes().to_vec()
    } else if numeric && bytes.len() == 8 && cap == 4 {
        let v = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        match i32::try_from(v) {
            Ok(v) => v.to_le_bytes().to_vec(),
            Err(_) => bytes,
        }
    } else {
        bytes
    };
    if cap < bytes.len() {
        wr_bytes(oldp, &bytes[..cap]);
        wr64(oldlenp, cap as u64);
        return Ret::Err(12);
    }
    wr_bytes(oldp, &bytes);
    wr64(oldlenp, bytes.len() as u64);
    Ret::Ok(0)
}

pub fn sysctl_by_name(name: &str, oldp: u64, oldlenp: u64, _newp: u64, _newlen: u64) -> Ret {
    sysctl_out(by_name(name), oldp, oldlenp, name)
}

fn sysctl(a: &[u64; 8]) -> Ret {
    let (namep, namelen, oldp, oldlenp) = (a[0], a[1] as usize, a[2], a[3]);
    let mib: Vec<u32> = (0..namelen.min(24))
        .map(|i| super::rd32(namep + i as u64 * 4))
        .collect();
    if mib.len() >= 2 && mib[0] == 0 && mib[1] == 3 {
        // sysctl.name2oid: name in newp
        let name = String::from_utf8_lossy(super::rd_bytes(a[4], a[5] as usize))
            .trim_end_matches('\0')
            .to_string();
        if by_name(&name).is_none() {
            crate::trace!("sysctl name2oid {name}: unknown");
            return Ret::Err(2);
        }
        let mut oids = OIDS.lock().unwrap();
        let idx = oids.iter().position(|n| *n == name).unwrap_or_else(|| {
            oids.push(name.clone());
            oids.len() - 1
        });
        if oldp != 0 {
            wr32(oldp, 0x5AB);
            wr32(oldp + 4, idx as u32);
        }
        if oldlenp != 0 {
            wr64(oldlenp, 8);
        }
        return Ret::Ok(0);
    }
    if mib.len() == 2 && mib[0] == 0x5AB {
        let name = OIDS
            .lock()
            .unwrap()
            .get(mib[1] as usize)
            .cloned()
            .unwrap_or_default();
        return sysctl_out(by_name(&name), oldp, oldlenp, &name);
    }
    if mib.len() >= 3 && mib[0] == 1 && mib[1] == 14 {
        // KERN_PROC: a zeroed kinfo_proc (no P_TRACED)
        let size = 648u64;
        if oldp == 0 {
            if oldlenp != 0 {
                wr64(oldlenp, size);
            }
            return Ret::Ok(0);
        }
        wr_bytes(oldp, &vec![0u8; size as usize]);
        wr32(oldp + 40 - 4 + 4, unsafe { sys::getpid() } as u32);
        wr64(oldlenp, size);
        return Ret::Ok(0);
    }
    if mib.len() >= 2 && mib[0] == 1 && mib[1] == 49 {
        // KERN_PROCARGS2
        return Ret::Err(22);
    }
    if let Some(b) = super::net::route_sysctl(&mib) {
        return sysctl_out(Some(Val::Bytes(b)), oldp, oldlenp, "net.route.iflist");
    }
    for (m, name) in MIB_NAMES {
        if *m == mib.as_slice() {
            return sysctl_out(by_name(name), oldp, oldlenp, name);
        }
    }
    super::log(&format!("sysctl: unknown mib {mib:?}"));
    Ret::Err(2)
}

/// `__mac_syscall(policy, call, arg)`. Only the Sandbox policy's check call
/// (libsystem_sandbox's `sandbox_check`) for `mach-lookup` of a global name is
/// answered: denied exactly when Sable's bootstrap port does not provide the
/// service, so the lookup would fail anyway. That is what lets QuartzCore
/// skip its 5 s wait for a render server (`CA::Render::Server::is_denied`).
/// Everything else is ENOSYS, as without a MAC policy.
///
/// The check's argument block: +0 result pointer (nonzero u64 = denied),
/// +8 pid, +16 operation, +24 filter type (6 = global name), +32 filter value.
fn mac_syscall(a: &[u64; 8]) -> Ret {
    if super::read_cstr(a[0]) != "Sandbox" || a[2] == 0 {
        return Ret::Err(78);
    }
    let args = a[2];
    if a[1] == 4 {
        // sandbox_container_path_for_pid / _for_audit_token
        let pid = super::rd64(args) as u32;
        let me = unsafe { sys::getpid() } as u32;
        if pid != me && pid != 0 {
            return Ret::Err(3);
        }
        let home = std::env::var("SABLE_SIM_HOME").unwrap_or_else(|_| "/tmp/sable-sim-home".into());
        let buf = super::rd64(args + 16);
        let cap = super::rd64(args + 24) as usize;
        if buf == 0 || cap <= home.len() {
            return Ret::Err(34);
        }
        wr_bytes(buf, home.as_bytes());
        super::wr_bytes(buf + home.len() as u64, &[0]);
        return Ret::Ok(0);
    }
    if a[1] == 12 {
        // sandbox_passthrough_access(fd, flags). CFPrefs asks whether its
        // open preferences file is writable. Reopen that inode through the
        // host sandbox, without changing it or following a replacement path.
        if super::rd64(args + 8) != 0x102 {
            return Ret::Err(45);
        }
        let fd = super::rd64(args) as i32;
        let file = format!("/proc/self/fd/{fd}");
        match std::fs::metadata(&file) {
            Ok(info) if info.is_file() => {}
            Ok(_) => return Ret::Err(45),
            Err(e) => return Ret::Err(errno(e.raw_os_error().unwrap_or(9))),
        }
        let path = std::ffi::CString::new(file).unwrap();
        let flags = 1 | 0o4000 | 0o2000000; // O_WRONLY | O_NONBLOCK | O_CLOEXEC
        return match sys::call(
            nr::OPENAT,
            [AT_FDCWD_LINUX, path.as_ptr() as u64, flags, 0, 0, 0],
        ) {
            Ok(opened) => lx(nr::CLOSE, [opened, 0, 0, 0, 0, 0]),
            Err(error) => Ret::Err(errno(error)),
        };
    }
    if a[1] != 2 {
        return Ret::Err(78);
    }
    let result = super::rd64(args);
    let op = super::read_cstr(super::rd64(args + 16));
    let filter = super::rd64(args + 24);
    if op != "mach-lookup" || filter != 6 || result == 0 {
        // A Simulator process runs without a sandbox profile: every other
        // check is allowed (ENOSYS read as "sandboxed": `log` refused to run)
        if result != 0 {
            super::wr64(result, 0);
        }
        return Ret::Ok(0);
    }
    let name = super::read_cstr(super::rd64(args + 32));
    let denied = !super::services::provided(&name);
    crate::trace!(
        "sandbox_check mach-lookup {name}: {}",
        if denied { "denied" } else { "allowed" }
    );
    super::wr64(result, denied as u64);
    Ret::Ok(0)
}

/// work_interval_ctl(operation, id, arg, len). Work intervals are scheduler
/// hints (CLPC); without them UIKit throws "Failed to create work interval"
/// when a scroll view starts dragging. Creation hands back an id (and, for
/// joinable intervals, a port); every other operation is accepted.
fn work_interval_ctl(a: &[u64; 8]) -> Ret {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    const CREATE: u64 = 1;
    const CREATE2: u64 = 5;
    match a[0] {
        CREATE => {
            if a[2] == 0 || a[3] < 8 {
                return Ret::Err(22);
            }
            super::wr64(a[2], NEXT.fetch_add(1, Ordering::Relaxed));
            Ret::Ok(0)
        }
        CREATE2 => {
            // struct work_interval_create_params { u64 id; u32 port; u32 create_flags; }
            if a[2] == 0 || a[3] < 16 {
                return Ret::Err(22);
            }
            let flags = super::rd32(a[2] + 12);
            let port = if flags & 0x1 != 0 {
                super::mach::new_port(super::mach::Kind::Receive)
            } else {
                0
            };
            super::wr64(a[2], NEXT.fetch_add(1, Ordering::Relaxed));
            super::wr32(a[2] + 8, port);
            Ret::Ok(0)
        }
        _ => Ret::Ok(0),
    }
}
