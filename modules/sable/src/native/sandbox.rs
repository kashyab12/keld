//! Per-process seccomp filter for native runs.
//!
//! Native guest code shares the host process, so the process itself is the
//! isolation unit: the CLI runs one guest per process, finishes every setup step
//! (reading inputs, mapping and rewriting the image, opening the UI input) and
//! then installs this allowlist. Guest code itself can never issue a syscall:
//! every `svc` is rewritten into a trap that Sable services in Rust. The filter
//! bounds what a compromised or buggy Sable runtime could still reach.
//! Anything else raises SIGSYS; the handler reports the number and exits 159.
use crate::Result;

/// aarch64 syscall numbers the host runtime needs after setup.
pub const ALLOWED: &[(u32, &str)] = &[
    (56, "openat"), // FileHost frame files
    (57, "close"),
    (38, "renameat"),
    (276, "renameat2"),
    (63, "read"),
    (64, "write"),
    (68, "pwrite64"), // FileHost frame ring (--frame-ring)
    (65, "readv"),
    (66, "writev"),
    (62, "lseek"),
    (79, "newfstatat"),
    (80, "fstat"),
    (291, "statx"),
    (25, "fcntl"),
    (214, "brk"),
    (222, "mmap"),
    (215, "munmap"),
    (216, "mremap"),
    (226, "mprotect"), // W^X flips for lazily created resume stubs
    (233, "madvise"),
    (98, "futex"),
    (134, "rt_sigaction"),
    (135, "rt_sigprocmask"),
    (139, "rt_sigreturn"),
    (132, "sigaltstack"),
    (107, "timer_create"),
    (110, "timer_settime"),
    (111, "timer_delete"),
    (113, "clock_gettime"),
    (178, "gettid"),
    (172, "getpid"),
    (124, "sched_yield"),
    (278, "getrandom"),
    (131, "tgkill"), // abort()
    (93, "exit"),
    (94, "exit_group"),
];

const AUDIT_ARCH_AARCH64: u32 = 0xc000_00b7;
const RET_ALLOW: u32 = 0x7fff_0000;
const RET_TRAP: u32 = 0x0003_0000;
const RET_KILL_PROCESS: u32 = 0x8000_0000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Filter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[repr(C)]
struct Program {
    len: u16,
    filter: *const Filter,
}

unsafe extern "C" {
    fn prctl(option: i32, ...) -> i32;
    fn sigaction(sig: i32, act: *const u8, old: *mut u8) -> i32;
    fn write(fd: i32, buf: *const std::ffi::c_void, len: usize) -> isize;
    fn _exit(code: i32) -> !;
}

fn program() -> Vec<Filter> {
    let ld = |k| Filter {
        code: 0x20, // BPF_LD | BPF_W | BPF_ABS
        jt: 0,
        jf: 0,
        k,
    };
    let ret = |k| Filter {
        code: 0x06, // BPF_RET | BPF_K
        jt: 0,
        jf: 0,
        k,
    };
    let n = ALLOWED.len() as u8;
    let mut p = vec![
        ld(4),
        Filter {
            code: 0x15, // BPF_JMP | BPF_JEQ | BPF_K
            jt: 1,
            jf: 0,
            k: AUDIT_ARCH_AARCH64,
        },
        ret(RET_KILL_PROCESS),
        ld(0),
    ];
    for (i, &(nr, _)) in ALLOWED.iter().enumerate() {
        p.push(Filter {
            code: 0x15,
            jt: n - i as u8, // to ALLOW
            jf: 0,
            k: nr,
        });
    }
    p.push(ret(RET_TRAP));
    p.push(ret(RET_ALLOW));
    p
}

extern "C" fn denied(_sig: i32, info: *mut u8, _uc: *mut u8) {
    // SAFETY: SIGSYS siginfo carries si_syscall at offset 24; only
    // async-signal-safe write/_exit are used.
    unsafe {
        let nr = info.add(24).cast::<i32>().read();
        let mut msg = [0u8; 48];
        let prefix = b"sable: seccomp denied syscall ";
        msg[..prefix.len()].copy_from_slice(prefix);
        let mut digits = [0u8; 10];
        let (mut v, mut n) = (nr.unsigned_abs(), 0);
        loop {
            digits[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for k in 0..n {
            msg[prefix.len() + k] = digits[n - 1 - k];
        }
        msg[prefix.len() + n] = b'\n';
        write(2, msg.as_ptr().cast(), prefix.len() + n + 1);
        _exit(159);
    }
}

/// Install the allowlist on the calling process (all threads created later).
pub fn install() -> Result<()> {
    let filters = program();
    let prog = Program {
        len: filters.len() as u16,
        filter: filters.as_ptr(),
    };
    let mut act = [0u8; 152];
    act[..8].copy_from_slice(&(denied as *const () as usize).to_le_bytes());
    act[136..140].copy_from_slice(&4i32.to_le_bytes()); // SA_SIGINFO
    // SAFETY: valid struct sigaction / sock_fprog images; the filter is copied
    // by the kernel during the prctl call.
    unsafe {
        if sigaction(31, act.as_ptr(), std::ptr::null_mut()) != 0 {
            return Err("seccomp: SIGSYS handler".into());
        }
        if prctl(38, 1u64, 0u64, 0u64, 0u64) != 0 {
            return Err("seccomp: PR_SET_NO_NEW_PRIVS failed".into());
        }
        if prctl(22, 2u64, &prog as *const Program, 0u64, 0u64) != 0 {
            return Err(format!(
                "seccomp: PR_SET_SECCOMP failed: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}
