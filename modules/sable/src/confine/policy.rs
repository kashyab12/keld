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
    /// `sable xjit FILE.elf`: a static aarch64 Linux program whose syscalls
    /// are forwarded (x86_64).
    Runner,
}

/// Entries are by name; a name this architecture does not have is skipped.
fn allow(v: &mut Vec<Entry>, name: &'static str) {
    let Some(nr) = super::nr::num(name) else {
        return;
    };
    v.push(Entry {
        nr,
        name,
        rule: Rule::Allow,
    });
}

fn any(v: &mut Vec<Entry>, name: &'static str, alts: Vec<Vec<Check>>) {
    let Some(nr) = super::nr::num(name) else {
        return;
    };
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
    allow(&mut v, "futex"); // locks, condvars, Darwin ulock/psynch
    allow(&mut v, "rt_sigreturn"); // every Darwin trap returns through it
    allow(&mut v, "clock_gettime"); // vDSO fallback, mach_absolute_time
    allow(&mut v, "read");
    allow(&mut v, "write");
    allow(&mut v, "pread64"); // dyld_sim, Mach-O headers
    allow(&mut v, "pwrite64"); // frame ring
    allow(&mut v, "readv");
    allow(&mut v, "writev");
    allow(&mut v, "lseek");
    allow(&mut v, "close");
    allow(&mut v, "getpid");
    allow(&mut v, "gettid");
    allow(&mut v, "sched_yield");
    // Memory: W^X always holds (see not_wx).
    any(&mut v, "mmap", not_wx(2));
    any(&mut v, "mprotect", not_wx(2));
    allow(&mut v, "munmap");
    allow(&mut v, "mremap"); // realloc of large buffers; keeps protection
    allow(&mut v, "madvise"); // thread stacks, Darwin madvise
    allow(&mut v, "mincore"); // darwin::prefetch: which of our own file pages are resident
    allow(&mut v, "brk"); // malloc
    // Files: Landlock decides which paths.
    allow(&mut v, "openat");
    allow(&mut v, "newfstatat");
    allow(&mut v, "fstat");
    allow(&mut v, "statx"); // std::fs::metadata
    allow(&mut v, "statfs"); // Darwin statfs (CoreFoundation)
    allow(&mut v, "fstatfs");
    allow(&mut v, "getdents64"); // directory listing
    allow(&mut v, "readlinkat"); // /proc/self/fd/N for mapped image paths
    allow(&mut v, "faccessat"); // Darwin access()
    allow(&mut v, "faccessat2");
    allow(&mut v, "mkdirat"); // data container, frames
    allow(&mut v, "unlinkat");
    allow(&mut v, "renameat"); // atomic writes (patch cache, frames)
    allow(&mut v, "renameat2");
    allow(&mut v, "symlinkat"); // Darwin symlink inside the data container
    allow(&mut v, "ftruncate"); // frame ring, Darwin ftruncate
    allow(&mut v, "fsync");
    allow(&mut v, "fdatasync");
    allow(&mut v, "fchmod");
    allow(&mut v, "fchmodat");
    allow(&mut v, "utimensat");
    allow(&mut v, "getcwd");
    allow(&mut v, "chdir");
    allow(&mut v, "fchdir");
    allow(&mut v, "dup");
    allow(&mut v, "dup3");
    allow(&mut v, "pipe2"); // Darwin pipe
    allow(&mut v, "eventfd2"); // a kqueue's descriptor number (darwin/kq.rs)
    allow(&mut v, "flock"); // zygote template lock
    allow(&mut v, "ppoll"); // Darwin poll/select, kqueue
    allow(&mut v, "timerfd_create"); // the kqueue service thread's deadline (darwin/kq.rs)
    allow(&mut v, "timerfd_settime");
    allow(&mut v, "pselect6");
    any(
        &mut v,
        "fcntl",
        // dup (0, 1030), fd flags (1, 2), status flags (3, 4), record locks
        // (F_GETLK 5, F_SETLK 6, F_SETLKW 7) and open-file-description locks
        // (F_OFD_GETLK 36, F_OFD_SETLK 37, F_OFD_SETLKW 38) on descriptors the
        // guest holds (Darwin's fcntl locks; SQLite); no F_SETOWN/F_SETSIG,
        // leases or seals.
        [0, 1, 2, 3, 4, 5, 6, 7, 36, 37, 38, 1030]
            .iter()
            .map(|&c| vec![eq(1, c)])
            .collect(),
    );
    any(
        &mut v,
        "ioctl",
        // TCGETS (isatty), TIOCGWINSZ, FIONREAD, FIONCLEX, FIOCLEX, FIONBIO
        [0x5401, 0x5413, 0x541b, 0x5450, 0x5451, 0x5421]
            .iter()
            .map(|&c| vec![eq(1, c)])
            .collect(),
    );
    // Signals: Landlock's signal scope (ABI 6) keeps them inside the app.
    allow(&mut v, "rt_sigaction");
    allow(&mut v, "rt_sigprocmask");
    allow(&mut v, "sigaltstack");
    allow(&mut v, "tgkill"); // thread_get_state samples, abort()
    allow(&mut v, "kill"); // Darwin kill (scoped)
    // Time.
    allow(&mut v, "clock_getres");
    allow(&mut v, "clock_nanosleep");
    allow(&mut v, "nanosleep");
    allow(&mut v, "restart_syscall"); // resumes a sleep a signal interrupted
    allow(&mut v, "gettimeofday");
    allow(&mut v, "timer_create"); // profiling and CPU-time timers
    allow(&mut v, "timer_gettime");
    allow(&mut v, "timer_settime");
    allow(&mut v, "timer_delete");
    // Identity and limits (read only).
    allow(&mut v, "getppid");
    allow(&mut v, "getuid");
    allow(&mut v, "geteuid");
    allow(&mut v, "getgid");
    allow(&mut v, "getegid");
    allow(&mut v, "uname");
    allow(&mut v, "sysinfo"); // Darwin host statistics
    allow(&mut v, "getrlimit");
    allow(&mut v, "getrusage");
    // prlimit64 only to read (new limit NULL)
    any(&mut v, "prlimit64", vec![vec![eq64(2, 0)]]);
    allow(&mut v, "getrandom");
    allow(&mut v, "sched_getaffinity"); // available_parallelism
    // Threads.
    any(
        &mut v,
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
    if let Some(nr) = super::nr::num("clone3") {
        v.push(Entry {
            nr,
            name: "clone3",
            rule: Rule::Errno(ENOSYS),
        });
    }
    allow(&mut v, "set_robust_list");
    allow(&mut v, "rseq");
    allow(&mut v, "set_tid_address");
    allow(&mut v, "exit");
    allow(&mut v, "exit_group");
    any(
        &mut v,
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
    if role == Role::Template && cfg!(target_arch = "x86_64") {
        // xjit: a forked launch gets its own copy of the code cache
        // (Jit::after_fork), a fresh memfd mapped RW and RX, never both
        allow(&mut v, "memfd_create");
    }
    if role == Role::Template {
        // A forked launch narrows itself (confine::narrow_child): a new
        // filter and a Landlock layer can only take privileges away.
        any(&mut v, "seccomp", vec![vec![eq(0, 1)]]); // SET_MODE_FILTER
        allow(&mut v, "landlock_create_ruleset");
        allow(&mut v, "landlock_add_rule");
        allow(&mut v, "landlock_restrict_self");
    }
    allow(&mut v, "membarrier"); // Swift and libdispatch barriers
    // x86_64 only: the older calls glibc and std make there instead of the
    // *at forms (absent from the aarch64 table, so skipped there)
    for name in [
        "open", "stat", "lstat", "access", "rename", "mkdir", "rmdir", "unlink", "readlink",
        "symlink", "chmod", "poll", "select", "pipe", "dup2", "time",
    ] {
        allow(&mut v, name);
    }
    // Sockets: Darwin BSD sockets. AF_UNIX always, IP per network policy.
    any(&mut v, "socket", families(network));
    any(&mut v, "socketpair", vec![vec![eq(0, AF_UNIX)]]);
    for name in [
        "connect",
        "bind",
        "listen",
        "accept",
        "accept4",
        "getsockname",
        "getpeername",
        "sendto",
        "recvfrom",
        "sendmsg",
        "recvmsg",
        "setsockopt",
        "getsockopt",
        "shutdown",
    ] {
        allow(&mut v, name);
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
    // x86_64: the older forms glibc uses there for the same file calls
    const KEEP_X86: &[&str] = &["open", "stat", "lstat", "rename", "access"];
    let mut p = policy(Role::Profile, Network::Off);
    p.entries
        .retain(|e| KEEP.contains(&e.name) || KEEP_X86.contains(&e.name));
    if cfg!(target_arch = "x86_64") {
        // The x86 engines translate guest code into a cache made before the
        // sandbox (jit, xjit): nothing may become executable afterwards.
        for e in p.entries.iter_mut() {
            if e.name == "mmap" || e.name == "mprotect" {
                e.rule = Rule::Any(vec![vec![bits_clear(2, PROT_EXEC)]]);
            }
        }
    }
    p
}

/// `sable xjit FILE.elf`: the general list without IP sockets and, as for
/// the profile engines on x86, nothing executable after the code cache.
pub fn runner() -> Policy {
    let mut p = policy(Role::Runner, Network::Off);
    for e in p.entries.iter_mut() {
        if e.name == "mmap" || e.name == "mprotect" {
            e.rule = Rule::Any(vec![vec![bits_clear(2, PROT_EXEC)]]);
        }
    }
    p
}

/// Name of a syscall for log lines, including the ones never allowed.
pub fn name(nr: u32) -> &'static str {
    super::nr::name(nr)
}
