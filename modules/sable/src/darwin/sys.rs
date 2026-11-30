//! The Linux host calls the Darwin personality uses (glibc, no crates).
#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_long, c_void};

pub type size_t = usize;

unsafe extern "C" {
    pub fn mmap(
        addr: *mut c_void,
        len: size_t,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        off: i64,
    ) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, len: size_t) -> c_int;
    pub fn mprotect(addr: *mut c_void, len: size_t, prot: c_int) -> c_int;
    pub fn madvise(addr: *mut c_void, len: size_t, advice: c_int) -> c_int;
    pub fn syscall(n: c_long, ...) -> c_long;
    pub fn __errno_location() -> *mut c_int;
    // same signature as native/: one declaration per symbol in the crate
    pub fn sigaction(sig: c_int, act: *const u8, old: *mut u8) -> c_int;
    pub fn sigaltstack(ss: *const StackT, old: *mut StackT) -> c_int;
    pub fn pthread_sigmask(how: c_int, set: *const u64, old: *mut u64) -> c_int;
    pub fn _exit(code: c_int) -> !;
    pub fn getpid() -> c_int;
    pub fn gettid() -> c_int;
    pub fn sched_yield() -> c_int;
    pub fn getentropy(buf: *mut c_void, len: size_t) -> c_int;
    pub fn realpath(path: *const c_char, out: *mut c_char) -> *mut c_char;
    pub fn free(p: *mut c_void);
    pub fn sysconf(name: c_int) -> c_long;
    pub fn prctl(option: c_int, ...) -> c_int;
    pub fn mallopt(param: c_int, value: c_int) -> c_int;
}

pub const PROT_READ: i32 = 1;
pub const PROT_WRITE: i32 = 2;
pub const PROT_EXEC: i32 = 4;
pub const MAP_SHARED: i32 = 1;
pub const MAP_PRIVATE: i32 = 2;
pub const MAP_FIXED: i32 = 0x10;
pub const MAP_ANON: i32 = 0x20;
pub const MAP_NORESERVE: i32 = 0x4000;
pub const MAP_FIXED_NOREPLACE: i32 = 0x100000;
pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

pub const SA_SIGINFO: u64 = 4;
pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
pub const SA_NODEFER: u64 = 0x4000_0000;

pub const SIGILL: i32 = 4;
pub const SIGTRAP: i32 = 5;
pub const SIGABRT: i32 = 6;
pub const SIGBUS: i32 = 7;
pub const SIGFPE: i32 = 8;
pub const SIGSEGV: i32 = 11;
pub const SIGPIPE: i32 = 13;
pub const SIGSYS: i32 = 31;
pub const SIGUSR1: i32 = 10;
pub const SIGUSR2: i32 = 12;
pub const SIGPROF: i32 = 27;

/// glibc `struct sigaction` on aarch64.
#[repr(C)]
pub struct SigAction {
    pub handler: usize,
    pub mask: [u64; 16],
    pub flags: i32,
    pub restorer: usize,
}

#[repr(C)]
pub struct StackT {
    pub sp: *mut c_void,
    pub flags: i32,
    pub size: usize,
}

pub fn errno() -> i32 {
    unsafe { *__errno_location() }
}

/// Linux aarch64 syscall numbers used directly.
#[cfg(target_arch = "aarch64")]
pub mod nr {
    pub const GETCWD: i64 = 17;
    pub const DUP: i64 = 23;
    pub const DUP3: i64 = 24;
    pub const FCNTL: i64 = 25;
    pub const IOCTL: i64 = 29;
    pub const MKDIRAT: i64 = 34;
    pub const UNLINKAT: i64 = 35;
    pub const SYMLINKAT: i64 = 36;
    pub const RENAMEAT: i64 = 38;
    pub const FTRUNCATE: i64 = 46;
    pub const FACCESSAT: i64 = 48;
    pub const CHDIR: i64 = 49;
    pub const FCHDIR: i64 = 50;
    pub const FCHMOD: i64 = 52;
    pub const FCHMODAT: i64 = 53;
    pub const OPENAT: i64 = 56;
    pub const CLOSE: i64 = 57;
    pub const PIPE2: i64 = 59;
    pub const GETDENTS64: i64 = 61;
    pub const LSEEK: i64 = 62;
    pub const READ: i64 = 63;
    pub const WRITE: i64 = 64;
    pub const READV: i64 = 65;
    pub const WRITEV: i64 = 66;
    pub const PREAD64: i64 = 67;
    pub const PWRITE64: i64 = 68;
    pub const PPOLL: i64 = 73;
    pub const TIMERFD_CREATE: i64 = 85;
    pub const TIMERFD_SETTIME: i64 = 86;
    pub const READLINKAT: i64 = 78;
    pub const NEWFSTATAT: i64 = 79;
    pub const FSTAT: i64 = 80;
    pub const FSYNC: i64 = 82;
    pub const UTIMENSAT: i64 = 88;
    pub const EXIT: i64 = 93;
    pub const EXIT_GROUP: i64 = 94;
    pub const FUTEX: i64 = 98;
    pub const NANOSLEEP: i64 = 101;
    pub const CLOCK_GETTIME: i64 = 113;
    pub const KILL: i64 = 129;
    pub const TGKILL: i64 = 131;
    pub const UNAME: i64 = 160;
    pub const GETRLIMIT: i64 = 163;
    pub const GETTIMEOFDAY: i64 = 169;
    pub const GETPID: i64 = 172;
    pub const GETPPID: i64 = 173;
    pub const GETUID: i64 = 174;
    pub const GETEUID: i64 = 175;
    pub const GETGID: i64 = 176;
    pub const GETEGID: i64 = 177;
    pub const GETTID: i64 = 178;
    pub const SOCKET: i64 = 198;
    pub const SOCKETPAIR: i64 = 199;
    pub const BIND: i64 = 200;
    pub const LISTEN: i64 = 201;
    pub const ACCEPT: i64 = 202;
    pub const ACCEPT4: i64 = 242;
    pub const CONNECT: i64 = 203;
    pub const GETSOCKNAME: i64 = 204;
    pub const GETPEERNAME: i64 = 205;
    pub const SENDTO: i64 = 206;
    pub const RECVFROM: i64 = 207;
    pub const SETSOCKOPT: i64 = 208;
    pub const GETSOCKOPT: i64 = 209;
    pub const SHUTDOWN: i64 = 210;
    pub const SENDMSG: i64 = 211;
    pub const RECVMSG: i64 = 212;
    pub const MMAP: i64 = 222;
    pub const MREMAP: i64 = 216;
    pub const MPROTECT: i64 = 226;
    pub const GETRANDOM: i64 = 278;
    pub const MEMFD_CREATE: i64 = 279;
    pub const SECCOMP: i64 = 277;
    pub const STATX: i64 = 291;
    pub const STATFS: i64 = 43;
    pub const FSTATFS: i64 = 44;
    pub const EVENTFD2: i64 = 19;
    pub const TIMER_CREATE: i64 = 107;
    pub const TIMER_SETTIME: i64 = 110;
}

/// Linux x86-64 syscall numbers (same names; guest code runs under xjit).
#[cfg(target_arch = "x86_64")]
pub mod nr {
    pub const GETCWD: i64 = 79;
    pub const DUP: i64 = 32;
    pub const DUP3: i64 = 292;
    pub const FCNTL: i64 = 72;
    pub const IOCTL: i64 = 16;
    pub const MKDIRAT: i64 = 258;
    pub const UNLINKAT: i64 = 263;
    pub const SYMLINKAT: i64 = 266;
    pub const RENAMEAT: i64 = 264;
    pub const FTRUNCATE: i64 = 77;
    pub const FACCESSAT: i64 = 269;
    pub const CHDIR: i64 = 80;
    pub const FCHDIR: i64 = 81;
    pub const FCHMOD: i64 = 91;
    pub const FCHMODAT: i64 = 268;
    pub const OPENAT: i64 = 257;
    pub const CLOSE: i64 = 3;
    pub const PIPE2: i64 = 293;
    pub const GETDENTS64: i64 = 217;
    pub const LSEEK: i64 = 8;
    pub const READ: i64 = 0;
    pub const WRITE: i64 = 1;
    pub const READV: i64 = 19;
    pub const WRITEV: i64 = 20;
    pub const PREAD64: i64 = 17;
    pub const PWRITE64: i64 = 18;
    pub const PPOLL: i64 = 271;
    pub const TIMERFD_CREATE: i64 = 283;
    pub const TIMERFD_SETTIME: i64 = 286;
    pub const READLINKAT: i64 = 267;
    pub const NEWFSTATAT: i64 = 262;
    pub const FSTAT: i64 = 5;
    pub const FSYNC: i64 = 74;
    pub const UTIMENSAT: i64 = 280;
    pub const EXIT: i64 = 60;
    pub const EXIT_GROUP: i64 = 231;
    pub const FUTEX: i64 = 202;
    pub const NANOSLEEP: i64 = 35;
    pub const CLOCK_GETTIME: i64 = 228;
    pub const KILL: i64 = 62;
    pub const TGKILL: i64 = 234;
    pub const UNAME: i64 = 63;
    pub const GETRLIMIT: i64 = 97;
    pub const GETTIMEOFDAY: i64 = 96;
    pub const GETPID: i64 = 39;
    pub const GETPPID: i64 = 110;
    pub const GETUID: i64 = 102;
    pub const GETEUID: i64 = 107;
    pub const GETGID: i64 = 104;
    pub const GETEGID: i64 = 108;
    pub const GETTID: i64 = 186;
    pub const SOCKET: i64 = 41;
    pub const SOCKETPAIR: i64 = 53;
    pub const BIND: i64 = 49;
    pub const LISTEN: i64 = 50;
    pub const ACCEPT: i64 = 43;
    pub const ACCEPT4: i64 = 288;
    pub const CONNECT: i64 = 42;
    pub const GETSOCKNAME: i64 = 51;
    pub const GETPEERNAME: i64 = 52;
    pub const SENDTO: i64 = 44;
    pub const RECVFROM: i64 = 45;
    pub const SETSOCKOPT: i64 = 54;
    pub const GETSOCKOPT: i64 = 55;
    pub const SHUTDOWN: i64 = 48;
    pub const SENDMSG: i64 = 46;
    pub const RECVMSG: i64 = 47;
    pub const MMAP: i64 = 9;
    pub const MREMAP: i64 = 25;
    pub const MPROTECT: i64 = 10;
    pub const GETRANDOM: i64 = 318;
    pub const MEMFD_CREATE: i64 = 319;
    pub const SECCOMP: i64 = 317;
    pub const STATX: i64 = 332;
    pub const STATFS: i64 = 137;
    pub const FSTATFS: i64 = 138;
    pub const EVENTFD2: i64 = 290;
    pub const TIMER_CREATE: i64 = 222;
    pub const TIMER_SETTIME: i64 = 223;
}

/// Linux `open` flags that differ between aarch64 and x86-64.
#[cfg(target_arch = "aarch64")]
pub const O_NOFOLLOW: u64 = 0x8000;
#[cfg(target_arch = "aarch64")]
pub const O_DIRECTORY: u64 = 0x4000;
#[cfg(target_arch = "x86_64")]
pub const O_NOFOLLOW: u64 = 0x2_0000;
#[cfg(target_arch = "x86_64")]
pub const O_DIRECTORY: u64 = 0x1_0000;

/// fstatat/fstat into the generic (aarch64) `struct stat` layout the rest of
/// the personality reads, whatever the host's own layout is.
pub fn stat_generic(n: i64, a: [u64; 6], out: &mut [u8; 128]) -> Result<u64, i32> {
    #[cfg(target_arch = "aarch64")]
    {
        let mut a = a;
        a[if n == nr::FSTAT { 1 } else { 2 }] = out.as_mut_ptr() as u64;
        call(n, a)
    }
    #[cfg(target_arch = "x86_64")]
    {
        // x86-64: dev, ino, nlink(u64), mode, uid, gid, pad, rdev, size,
        // blksize(i64), blocks, atime, mtime, ctime (144 bytes)
        let mut x = [0u8; 144];
        let mut a = a;
        a[if n == nr::FSTAT { 1 } else { 2 }] = x.as_mut_ptr() as u64;
        let r = call(n, a)?;
        let g = |o: usize, l: usize| x[o..o + l].to_vec();
        out.fill(0);
        let mut put = |o: usize, b: &[u8]| out[o..o + b.len()].copy_from_slice(b);
        put(0, &g(0, 8)); // dev
        put(8, &g(8, 8)); // ino
        put(16, &g(24, 4)); // mode
        put(20, &g(16, 4)); // nlink
        put(24, &g(28, 4)); // uid
        put(28, &g(32, 4)); // gid
        put(32, &g(40, 8)); // rdev
        put(48, &g(48, 8)); // size
        put(56, &g(56, 4)); // blksize
        put(64, &g(64, 8)); // blocks
        put(72, &g(72, 48)); // atime, mtime, ctime
        Ok(r)
    }
}

/// # Safety
/// A raw Linux syscall: the caller guarantees the arguments are valid for `n`.
pub unsafe fn raw(n: i64, a: [u64; 6]) -> i64 {
    unsafe { syscall(n as c_long, a[0], a[1], a[2], a[3], a[4], a[5]) as i64 }
}

/// Result of a raw Linux call: Ok(value) or Err(linux errno).
pub fn call(n: i64, a: [u64; 6]) -> Result<u64, i32> {
    let r = unsafe { raw(n, a) };
    if r == -1 { Err(errno()) } else { Ok(r as u64) }
}

pub fn now_ns(clock: i32) -> u64 {
    let mut ts = [0i64; 2];
    unsafe {
        raw(
            nr::CLOCK_GETTIME,
            [clock as u64, ts.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
    };
    ts[0] as u64 * 1_000_000_000 + ts[1] as u64
}

pub fn write_all(fd: i32, bytes: &[u8]) {
    let mut off = 0;
    while off < bytes.len() {
        let r = unsafe {
            raw(
                nr::WRITE,
                [
                    fd as u64,
                    bytes[off..].as_ptr() as u64,
                    (bytes.len() - off) as u64,
                    0,
                    0,
                    0,
                ],
            )
        };
        if r <= 0 {
            break;
        }
        off += r as usize;
    }
}

#[cfg(target_arch = "aarch64")]
pub fn cntvct() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) v) };
    v
}

#[cfg(target_arch = "aarch64")]
pub fn cntfrq() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) v) };
    v
}

/// x86-64: the guest's generic timer is xjit's (24 MHz, CLOCK_MONOTONIC).
#[cfg(target_arch = "x86_64")]
pub fn cntvct() -> u64 {
    crate::xjit::interp::counter()
}

#[cfg(target_arch = "x86_64")]
pub fn cntfrq() -> u64 {
    crate::xjit::interp::CNTFRQ
}

/// x86-64: translated code is invalidated through `trap::code_changed`; the
/// host's instruction fetch is coherent.
#[cfg(target_arch = "x86_64")]
pub fn flush_icache(_start: u64, _len: u64) {}

/// Make freshly written instructions visible to instruction fetch.
#[cfg(target_arch = "aarch64")]
pub fn flush_icache(start: u64, len: u64) {
    let ctr: u64;
    unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let dline = 4u64 << ((ctr >> 16) & 0xf);
    let iline = 4u64 << (ctr & 0xf);
    let end = start + len;
    let mut a = start & !(dline - 1);
    while a < end {
        unsafe { core::arch::asm!("dc cvau, {}", in(reg) a) };
        a += dline;
    }
    unsafe { core::arch::asm!("dsb ish") };
    let mut a = start & !(iline - 1);
    while a < end {
        unsafe { core::arch::asm!("ic ivau, {}", in(reg) a) };
        a += iline;
    }
    unsafe { core::arch::asm!("dsb ish", "isb") };
}
