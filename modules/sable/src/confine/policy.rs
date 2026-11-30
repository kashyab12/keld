//! The syscall allowlists (Linux aarch64 numbers), with the reason for each
//! entry. Derived from strace runs of the real-runtime corpus, the zygote and
//! input tests and the FirstFrame profile (docs/security.md, "Method"), plus
//! every call the Darwin personality forwards (darwin/sys.rs `nr`).
//!
//! What is deliberately absent: execve/execveat, ptrace, process_vm_*,
//! mount/umount/pivot_root/chroot, unshare/setns, bpf, io_uring_*,
//! perf_event_open, userfaultfd, keyctl/add_key/request_key, kexec, init/
//! finit/delete_module, memfd_create, pkey_*, personality, quotactl, the
//! *xattr family, open_by_handle_at, name_to_handle_at, fanotify, inotify,
//! mknod, setuid/setgid and friends, capset (after setup), seccomp itself
//! (no further filters can be added by the guest; Sable adds its zygote-child
//! layer before guest code resumes), and landlock_* (likewise).

use super::seccomp::{Check, Entry, Policy, Rule, bits_clear, eq, eq64};

const PROT_WRITE: u32 = 2;
const PROT_EXEC: u32 = 4;
const AF_UNIX: u32 = 1;
const AF_INET: u32 = 2;
const AF_INET6: u32 = 10;
const ENOSYS: u16 = 38;

/// Clone flags for a thread, as glibc's pthread_create passes them.
pub const CLONE_THREAD_FLAGS: u32 = 0x003d_0f00;
/// fork(): SIGCHLD | CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID.
pub const CLONE_FORK_FLAGS: u32 = 0x0120_0011;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    /// No IP sockets at all.
    Off,
    /// IP sockets, but in a private network namespace that only has `lo`
    /// (when a namespace could be made; see confine::ns).
    Loopback,
    /// The host's network.
    On,
}

/// Which engine the process runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// `sable sim`: the real runtime and the Darwin personality.
    Sim,
    /// `sable sim --zygote-serve`: as Sim, and it forks launches.
    Template,
    /// `sable run` interp/native: the FirstFrame profile engines.
    Profile,
}

fn allow(v: &mut Vec<Entry>, nr: u32, name: &'static str) {
    v.push(Entry {
        nr,
        name,
        rule: Rule::Allow,
    });
}

fn any(v: &mut Vec<Entry>, nr: u32, name: &'static str, alts: Vec<Vec<Check>>) {
    v.push(Entry {
        nr,
        name,
        rule: Rule::Any(alts),
    });
}

/// No mapping is ever writable and executable at once.
fn not_wx(arg: u8) -> Vec<Vec<Check>> {
    vec![
        vec![bits_clear(arg, PROT_EXEC)],
        vec![bits_clear(arg, PROT_WRITE)],
    ]
}

fn families(network: Network) -> Vec<Vec<Check>> {
    let mut f = vec![vec![eq(0, AF_UNIX)]];
    if network != Network::Off {
        f.push(vec![eq(0, AF_INET)]);
        f.push(vec![eq(0, AF_INET6)]);
    }
    f
}

pub fn policy(role: Role, network: Network) -> Policy {
    let mut v = Vec::new();
    // Hot calls first: the filter is a linear chain.
    allow(&mut v, 98, "futex"); // locks, condvars, Darwin ulock/psynch
    allow(&mut v, 139, "rt_sigreturn"); // every Darwin trap returns through it
    allow(&mut v, 113, "clock_gettime"); // vDSO fallback, mach_absolute_time
    allow(&mut v, 63, "read");
    allow(&mut v, 64, "write");
    allow(&mut v, 67, "pread64"); // dyld_sim, Mach-O headers
    allow(&mut v, 68, "pwrite64"); // frame ring
    allow(&mut v, 65, "readv");
    allow(&mut v, 66, "writev");
    allow(&mut v, 62, "lseek");
    allow(&mut v, 57, "close");
    allow(&mut v, 172, "getpid");
    allow(&mut v, 178, "gettid");
    allow(&mut v, 124, "sched_yield");
    // Memory: W^X always holds (see not_wx).
    any(&mut v, 222, "mmap", not_wx(2));
    any(&mut v, 226, "mprotect", not_wx(2));
    allow(&mut v, 215, "munmap");
    allow(&mut v, 216, "mremap"); // realloc of large buffers; keeps protection
    allow(&mut v, 233, "madvise"); // thread stacks, Darwin madvise
    allow(&mut v, 214, "brk"); // malloc
    // Files: Landlock decides which paths.
    allow(&mut v, 56, "openat");
    allow(&mut v, 79, "newfstatat");
    allow(&mut v, 80, "fstat");
    allow(&mut v, 291, "statx"); // std::fs::metadata
    allow(&mut v, 43, "statfs"); // Darwin statfs (CoreFoundation)
    allow(&mut v, 44, "fstatfs");
    allow(&mut v, 61, "getdents64"); // directory listing
    allow(&mut v, 78, "readlinkat"); // /proc/self/fd/N for mapped image paths
    allow(&mut v, 48, "faccessat"); // Darwin access()
    allow(&mut v, 439, "faccessat2");
    allow(&mut v, 34, "mkdirat"); // data container, frames
    allow(&mut v, 35, "unlinkat");
    allow(&mut v, 38, "renameat"); // atomic writes (patch cache, frames)
    allow(&mut v, 276, "renameat2");
    allow(&mut v, 36, "symlinkat"); // Darwin symlink inside the data container
    allow(&mut v, 46, "ftruncate"); // frame ring, Darwin ftruncate
    allow(&mut v, 82, "fsync");
    allow(&mut v, 83, "fdatasync");
    allow(&mut v, 52, "fchmod");
    allow(&mut v, 53, "fchmodat");
    allow(&mut v, 88, "utimensat");
    allow(&mut v, 17, "getcwd");
    allow(&mut v, 49, "chdir");
    allow(&mut v, 50, "fchdir");
    allow(&mut v, 23, "dup");
    allow(&mut v, 24, "dup3");
    allow(&mut v, 59, "pipe2"); // Darwin pipe
    allow(&mut v, 19, "eventfd2"); // a kqueue's descriptor number (darwin/kq.rs)
    allow(&mut v, 32, "flock"); // zygote template lock
    allow(&mut v, 73, "ppoll"); // Darwin poll/select, kqueue
    allow(&mut v, 72, "pselect6");
    any(
        &mut v,
        25,
        "fcntl",
        // dup (0, 1030), fd flags (1, 2), status flags (3, 4); no locks
        // beyond what Darwin forwards, no F_SETOWN/F_SETSIG/leases/seals.
        [0, 1, 2, 3, 4, 1030]
            .iter()
            .map(|&c| vec![eq(1, c)])
            .collect(),
    );
    any(
        &mut v,
        29,
        "ioctl",
        // TCGETS (isatty), TIOCGWINSZ, FIONREAD, FIONCLEX, FIOCLEX, FIONBIO
        [0x5401, 0x5413, 0x541b, 0x5450, 0x5451, 0x5421]
            .iter()
            .map(|&c| vec![eq(1, c)])
            .collect(),
    );
    // Signals: Landlock's signal scope (ABI 6) keeps them inside the app.
    allow(&mut v, 134, "rt_sigaction");
    allow(&mut v, 135, "rt_sigprocmask");
    allow(&mut v, 132, "sigaltstack");
    allow(&mut v, 131, "tgkill"); // thread_get_state samples, abort()
    allow(&mut v, 129, "kill"); // Darwin kill (scoped)
    // Time.
    allow(&mut v, 114, "clock_getres");
    allow(&mut v, 115, "clock_nanosleep");
    allow(&mut v, 101, "nanosleep");
    allow(&mut v, 128, "restart_syscall"); // resumes a sleep a signal interrupted
    allow(&mut v, 169, "gettimeofday");
    allow(&mut v, 107, "timer_create"); // profiling and CPU-time timers
    allow(&mut v, 108, "timer_gettime");
    allow(&mut v, 110, "timer_settime");
    allow(&mut v, 111, "timer_delete");
    // Identity and limits (read only).
    allow(&mut v, 173, "getppid");
    allow(&mut v, 174, "getuid");
    allow(&mut v, 175, "geteuid");
    allow(&mut v, 176, "getgid");
    allow(&mut v, 177, "getegid");
    allow(&mut v, 160, "uname");
    allow(&mut v, 179, "sysinfo"); // Darwin host statistics
    allow(&mut v, 163, "getrlimit");
    allow(&mut v, 165, "getrusage");
    // prlimit64 only to read (new limit NULL)
    any(&mut v, 261, "prlimit64", vec![vec![eq64(2, 0)]]);
    allow(&mut v, 278, "getrandom");
    allow(&mut v, 123, "sched_getaffinity"); // available_parallelism
    // Threads.
    any(
        &mut v,
        220,
        "clone",
        if role == Role::Template {
            vec![
                vec![eq64(0, CLONE_THREAD_FLAGS)],
                vec![eq64(0, CLONE_FORK_FLAGS)],
            ]
        } else {
            vec![vec![eq64(0, CLONE_THREAD_FLAGS)]]
        },
    );
    // clone3's flags are in memory, where seccomp cannot look: ENOSYS makes
    // glibc fall back to clone, whose flags it can.
    v.push(Entry {
        nr: 435,
        name: "clone3",
        rule: Rule::Errno(ENOSYS),
    });
    allow(&mut v, 99, "set_robust_list");
    allow(&mut v, 293, "rseq");
    allow(&mut v, 96, "set_tid_address");
    allow(&mut v, 93, "exit");
    allow(&mut v, 94, "exit_group");
    any(
        &mut v,
        167,
        "prctl",
        // PR_SET_NAME, PR_GET_NAME, PR_SET_VMA (glibc names stacks)
        vec![
            vec![eq(0, 15)],
            vec![eq(0, 16)],
            vec![eq(0, 0x5356_4d41)],
            vec![eq(0, 38), eq64(1, 1)], // PR_SET_NO_NEW_PRIVS: only tightens
            vec![eq(0, 39)],             // PR_GET_NO_NEW_PRIVS
        ],
    );
    if role == Role::Template {
        // A forked launch narrows itself (confine::narrow_child): a new
        // filter and a Landlock layer can only take privileges away.
        any(&mut v, 277, "seccomp", vec![vec![eq(0, 1)]]); // SET_MODE_FILTER
        allow(&mut v, 444, "landlock_create_ruleset");
        allow(&mut v, 445, "landlock_add_rule");
        allow(&mut v, 446, "landlock_restrict_self");
    }
    allow(&mut v, 283, "membarrier"); // Swift and libdispatch barriers
    // Sockets: Darwin BSD sockets. AF_UNIX always, IP per network policy.
    any(&mut v, 198, "socket", families(network));
    any(&mut v, 199, "socketpair", vec![vec![eq(0, AF_UNIX)]]);
    for (nr, name) in [
        (203, "connect"),
        (200, "bind"),
        (201, "listen"),
        (202, "accept"),
        (242, "accept4"),
        (204, "getsockname"),
        (205, "getpeername"),
        (206, "sendto"),
        (207, "recvfrom"),
        (211, "sendmsg"),
        (212, "recvmsg"),
        (208, "setsockopt"),
        (209, "getsockopt"),
        (210, "shutdown"),
    ] {
        allow(&mut v, nr, name);
    }
    Policy {
        entries: v,
        host_ranges: None,
    }
}

/// `sable run` (interp and native): the profile engines need far less. The
/// guest's own Darwin calls are emulated in Rust; the host writes frame
/// files and the frame ring, reads input, and keeps its CPU-time timer.
pub fn profile() -> Policy {
    const KEEP: &[&str] = &[
        "openat", // frame files
        "close",
        "renameat",
        "renameat2",
        "read",
        "write",
        "pwrite64", // frame ring
        "readv",
        "writev",
        "lseek",
        "newfstatat",
        "fstat",
        "statx",
        "fcntl",
        "brk",
        "mmap",
        "munmap",
        "mremap",
        "mprotect", // W^X flips for lazily created resume stubs
        "madvise",
        "futex",
        "rt_sigaction",
        "rt_sigprocmask",
        "rt_sigreturn",
        "sigaltstack",
        "timer_create",
        "timer_settime",
        "timer_delete",
        "clock_gettime",
        "restart_syscall",
        "gettid",
        "getpid",
        "sched_yield",
        "getrandom",
        "tgkill", // abort()
        "exit",
        "exit_group",
    ];
    let mut p = policy(Role::Profile, Network::Off);
    p.entries.retain(|e| KEEP.contains(&e.name));
    p
}

/// Name of a syscall for log lines, including the ones never allowed.
pub fn name(nr: u32) -> &'static str {
    match nr {
        221 => "execve",
        281 => "execveat",
        117 => "ptrace",
        270 => "process_vm_readv",
        271 => "process_vm_writev",
        40 => "mount",
        39 => "umount2",
        97 => "unshare",
        268 => "setns",
        280 => "bpf",
        425 => "io_uring_setup",
        241 => "perf_event_open",
        282 => "userfaultfd",
        219 => "keyctl",
        217 => "add_key",
        279 => "memfd_create",
        277 => "seccomp",
        444..=446 => "landlock",
        462 => "mseal",
        288 => "pkey_mprotect",
        33 => "mknodat",
        146 | 144 | 147 | 143 => "setuid/setgid",
        91 => "capset",
        222 => "mmap",
        226 => "mprotect",
        220 => "clone",
        198 => "socket",
        25 => "fcntl",
        29 => "ioctl",
        167 => "prctl",
        261 => "prlimit64",
        _ => "",
    }
}
