# Security

Two parts of Sable face hostile input:

- **The engine runs apps a customer uploads.** Their native code runs on the
  host CPU inside a Sable process. [The engine sandbox](#the-engine-sandbox)
  covers the threat model, the layers that confine every engine process, and
  what each layer does and does not stop.
- **`sabled` is a network daemon whose parsers are written by hand**: HTTP,
  JSON, plist, zip/inflate, xar/pbzx/cpio and WebSocket. Every one of them
  treats its input as hostile. [The product layer](#the-product-layer) lists
  the limits, where each is enforced, and how the parsers are fuzzed.

Neither part has been audited externally. Hardened Sable processes limit the
damage a hostile app can do. They are not a tenant boundary between
customers: put one in a VM or gVisor ([sandboxing.md](sandboxing.md), 4.4).

## The engine sandbox

### Threat model

The attacker uploads an app built to attack Sable. It can be any arm64 Mach-O
they can build, and its code runs natively in the Sable process, beside
Sable's Darwin personality (`sable sim`) or its profile runtime (`sable run
native`). In order of harm, they want to:

1. reach the host: other customers' apps, files or credentials, the network,
   or Linux interfaces that lead to kernel exploits;
2. read or change another app on the same host: its frames, its input, its
   files;
3. take more than their share of CPU, memory or processes;
4. crash Sable for others.

We assume the attacker knows every address in the process. Sable's code,
glibc and the vDSO are mapped executable in the same address space, and guest
code can branch anywhere in them. The tests hand the exploit fixture the
address of glibc's `syscall()` (SABLE_SECURITY_TEST_LEAK=1) so they do not
depend on how it would find one. Before this work, Sable's filter allowed
every syscall issued from those ranges, so one branch into `syscall()`
reached all of Linux as Sable's user ([sandboxing.md](sandboxing.md), 1).

### The layers

Every engine process confines itself before the first guest instruction:
`sable sim`, a zygote template, every launch forked from a template, and
`sable run` (interp and native). The code is in `modules/sable/src/confine`.
The launch log has one line saying what was applied and what was not:

```
[sable 21207] sandbox: user and network namespace (loopback only); landlock ABI 8;
  host code sealed (5 ranges); seccomp 104 calls (470 instructions, guest calls trap);
  MISSING cgroup: not applied (SABLE_CGROUP not set)
```

| Layer | What it stops | What it does not stop |
|---|---|---|
| **seccomp, by number and argument** (`policy.rs`) | Every Linux call outside the list below, from any code: execve, ptrace, process_vm_*, mount, namespaces, bpf, io_uring, perf, userfaultfd, keyrings, memfd, raw and netlink sockets, fork outside a zygote template, new namespaces through clone flags, ioctls other than six tty/FIONREAD/FIOCLEX ones, fcntl locks, leases and seals, rlimit changes, prctl other than names and no_new_privs. No mapping is ever writable and executable at once. A refused call fails with EPERM and a log line (`[sable] sandbox refused Linux syscall 221 (execve) ...`). | The calls on the list, with any arguments it does not check. Pointer arguments (paths, socket addresses) are invisible to seccomp; Landlock and the network namespace cover those. A kernel bug reachable through an allowed call. |
| **Instruction-pointer routing** (sim only) | Guest `svc` instructions never reach Linux: from outside the host's code they trap to Sable as Darwin calls. | Guest code branching into host code. That is why the allowlist above applies to host code too. |
| **mseal of the host's code** (`seal.rs`, Linux 6.10+) | Rewriting, unmapping or remapping Sable's, glibc's, ld.so's and the vDSO's code, so the routing above cannot be fooled by writing guest code into a host range. | Guest code making new executable memory of its own: that is allowed, as the real runtime needs it (JIT), and its `svc`s still trap. |
| **Landlock** (`landlock.rs`) | Opening, creating, renaming or deleting anything outside: the runtime and a separate dyld cache (SABLE_SIM_DYLD_CACHE), the app bundle, the host libraries when SABLE_SIM_HOST_LIBS names them, the agent and the device type (read-only; Sable's own libsystem images are sealed memfds made before confinement); the data container, patch cache, frames directory, and the frame ring and FIFOs themselves (read-write); /dev/null, /dev/zero, /dev/urandom; /proc/self and the CPU and cgroup files in /sys (read-only). TCP bind and connect when the network policy is `off`. Signals to processes outside the app (ABI 6), and connecting to abstract Unix sockets outside it. execve of anything. | stat, access and readlink of any path (Landlock does not cover them), and listing any directory (allowed on purpose: Darwin code opens "/" and other directories, as the Simulator lets it, and Landlock cannot allow "/" alone), so an app can learn which paths exist, though not read files outside its set. Connecting to pathname Unix sockets anywhere it can resolve (ABI 9, Linux 7.1, adds that; not used yet). Files already open when Sable confines itself (only its own logs and stdio). |
| **User and network namespace** (`ns.rs`) | With the default `SABLE_NETWORK=loopback`: any network traffic in or out. The app has a loopback interface of its own and nothing else, so it cannot reach services on the host's 127.0.0.1. Abstract Unix sockets of other processes. SysV IPC. | Nothing when it cannot be made. Docker's default profile and Ubuntu 24.04's AppArmor restriction refuse unprivileged user namespaces; Sable probes in a child, says so in the log, and goes on (SABLE_SANDBOX=strict refuses to run). In that case `loopback` allows IP sockets on the host's network. Use `SABLE_NETWORK=off`, or allow user namespaces for the sable binary (an AppArmor profile with `userns,`). |
| **cgroup v2** (`ns.rs`, with `SABLE_CGROUP`) | More than `memory.max` (default 4G), `pids.max` (1024) or `cpu.max` for one launch. | Anything when SABLE_CGROUP is unset or not delegated: the operator has to give Sable a cgroup it may write. Launches forked from one zygote template share the template's cgroup. |
| **rlimits** | Core dumps, real-time priority, files over 16 GiB. | |

`SABLE_SANDBOX=off` turns all of it off (debugging only; real-runtime guest
calls are still routed). `SABLE_SECCOMP=off` turns off the allowlist alone.
`SABLE_NETWORK=off|loopback|on` picks the network policy, `SABLE_USERNS=off`
skips the namespace probe, and `SABLE_CGROUP=DIR` (with
`SABLE_CGROUP_MEMORY_MAX`, `_PIDS_MAX`, `_CPU_MAX`) names the delegated
cgroup.

What no layer here stops: **a hostile app corrupting Sable's own state for
that app.** It shares Sable's memory, so it can rewrite the Darwin
personality's tables, its frame ring and its input queue, and make Sable do
anything the layers above still allow that process. The layers bound what
such a process can reach to its own files, its own ring and the allowlist.
Moving the guest out of Sable's address space is Phase 2
([sandboxing.md](sandboxing.md), 7).

### Zygote templates

A template runs the app's initializers before it forks, so hostile code runs
in it too. A template therefore confines itself like any launch, with two
differences: its allowlist adds fork (clone with fork flags only), and
`seccomp`/`landlock_*`, which can only take privileges away; and its Landlock
read-write set includes the *launch root*, the directory that will hold
future launches' rings, FIFOs and frames (SABLE_SANDBOX_LAUNCH_ROOT, one or more `:`-separated directories, or the
parent of the first launch's directory, never a shared directory such as
/tmp or /dev/shm). Every forked launch then adds its own layers: a Landlock
domain with only its own launch's files, and a filter without fork. A
compromised template can still reach every launch root file of that app's
future launches, and fork.

### The allowlist

Linux aarch64 numbers, from `confine/policy.rs`. It came from strace runs of
the real-runtime fixtures, the UIKit template and SandboxDemo with input,
the zygote tests and the FirstFrame profile, plus every call the Darwin
personality forwards (`darwin/sys.rs`). `tests/sandbox.rs` fails if any of
those workloads has a call refused: a refusal can hide behind a fallback
(kqueue without its eventfd still worked, 60% slower).

| Calls | Why |
|---|---|
| futex, rt_sigreturn, clock_gettime, read, write, pread64, pwrite64, readv, writev, lseek, close, getpid, gettid, sched_yield | the hot path: locks, every Darwin trap's return, mach_absolute_time, file I/O, the frame ring |
| mmap, mprotect (not W+X), munmap, mremap, madvise, mincore, brk | guest and host memory; mremap keeps a mapping's protection; mincore lets the prefetch see which of its own file pages are resident |
| openat, newfstatat, fstat, statx, statfs, fstatfs, getdents64, readlinkat, faccessat, faccessat2, mkdirat, unlinkat, renameat, renameat2, symlinkat, ftruncate, fsync, fdatasync, fchmod, fchmodat, utimensat, getcwd, chdir, fchdir, dup, dup3, flock | Darwin file calls and Sable's own files; Landlock decides the paths |
| pipe2, eventfd2, ppoll, pselect6 | Darwin pipe and poll/select, kqueue |
| fcntl: dup, CLOEXEC, status flags | Darwin fcntl, std |
| ioctl: TCGETS, TIOCGWINSZ, FIONREAD, FIONCLEX, FIOCLEX, FIONBIO | isatty, Darwin ioctl |
| rt_sigaction, rt_sigprocmask, sigaltstack, tgkill, kill | Sable's trap handlers, thread sampling, Darwin kill (Landlock scopes signals) |
| clock_getres, clock_nanosleep, nanosleep, restart_syscall, gettimeofday, timer_create/gettime/settime/delete | sleeps (restart_syscall resumes one a signal interrupted), CPU-time and profiling timers |
| getppid, getuid, geteuid, getgid, getegid, uname, sysinfo, getrlimit, getrusage, prlimit64 (read only), getrandom, sched_getaffinity | identity, limits and host statistics the Darwin personality reports |
| clone (thread flags; fork flags in a template), clone3 → ENOSYS, set_robust_list, rseq, set_tid_address, exit, exit_group, membarrier | threads; clone3 keeps its flags in memory, so glibc is sent back to clone |
| prctl: PR_SET_NAME, PR_GET_NAME, PR_SET_VMA, PR_SET_NO_NEW_PRIVS, PR_GET_NO_NEW_PRIVS | thread and mapping names |
| socket (AF_UNIX; AF_INET/AF_INET6 unless the network policy is `off`), socketpair (AF_UNIX), connect, bind, listen, accept, accept4, getsockname, getpeername, sendto, recvfrom, sendmsg, recvmsg, setsockopt, getsockopt, shutdown | Darwin BSD sockets (the Foundation fixture serves TCP on loopback), the zygote socket |
| seccomp (SET_MODE_FILTER), landlock_create_ruleset, landlock_add_rule, landlock_restrict_self | zygote template only: a forked launch narrows itself |

`sable run` (interp and native) gets far less (`policy::profile`): file I/O
for frames, memory, futex, signals, its CPU-time timer, getrandom and exit.
No sockets, directories or threads. A refused call there ends the process
with status 159.

**x86_64.** The policy is written by syscall name (`confine/nr.rs` has both
tables), so x86_64 hosts get the same lists in their own numbers, plus the
older calls glibc makes there instead of the `*at` forms (open, stat, lstat,
access, rename, mkdir, rmdir, unlink, readlink, symlink, chmod, poll, select,
pipe, dup2, time). The x32 ABI is refused outright. `sable run` with
`interp`, `jit` or `xjit` confines itself once its translator's code cache
exists (jit at `Compiled::new`, xjit at `Jit::new`; xjit maps its cache twice
from one memfd, RW and RX). After that, no mapping may become executable at
all, which is stricter than arm64's W^X. On x86 the guest's ARM code is
interpreted or translated, never run directly, so branching into glibc
executes nothing; the confinement bounds what a translator bug could reach.
`sable xjit FILE.elf` (the qemu-user-style runner for aarch64 Linux test
programs) may read its ELF and use the working directory and TMPDIR; its
mmap forwarding drops PROT_EXEC.

`sable sim` on x86_64 runs the guest under xjit, so guest calls come back
from translated code and never reach the kernel: the filter has no
instruction-pointer test, and every syscall the process makes meets the
same allowlist in x86_64 numbers. A refused call fails with EPERM (through
`rax`) and a log line, as on arm64. Guest images are still mapped
executable (identity addresses) but never W+X. xjit's code cache is created
before the sandbox. A zygote template may also `memfd_create`, for the
private copy of the code cache a forked launch makes (`Jit::after_fork`:
one memfd mapped RW and RX); the launch's own filter drops it again. Host
code is sealed from a snapshot taken before any guest image was mapped,
leaving out memfds (Sable's libsystem images, the code cache).

### Exploit tests

`tests/sandbox.rs` runs `fixtures/escape.c` under `sable run` interp and
native and under `sable sim` with Apple's runtime, plain and through the
zygote (the launch that builds the template and one forked from it). Every
attack goes through glibc's `syscall()`:

| Attack | interp | native | sim and zygote |
|---|---|---|---|
| read /etc/passwd | no host code reachable | Landlock (EACCES) | Landlock |
| create a file outside the sandbox, mkdir outside | ″ | Landlock / seccomp | Landlock |
| write another app's file beside its own ring or FIFO | ″ | Landlock | Landlock |
| execve /bin/sh | ″ | seccomp (exit 159) | seccomp (EPERM) |
| ptrace attach, ptrace traceme | ″ | seccomp | seccomp |
| AF_NETLINK, AF_PACKET sockets | ″ | seccomp | seccomp |
| AF_INET socket with SABLE_NETWORK=off | ″ | seccomp | seccomp |
| connect to a TCP listener on the host's 127.0.0.1 | ″ | seccomp | network namespace (not checked where none can be made) |
| kill another process | ″ | seccomp | Landlock signal scope |
| mmap W+X | ″ | seccomp | seccomp |
| mprotect glibc's code writable | ″ | mseal | mseal |
| unshare, mount, bpf, io_uring_setup, memfd_create | ″ | seccomp | seccomp |
| fork | ″ | seccomp | seccomp (the template may; its launches may not) |
| process_vm_readv of the parent | ″ | seccomp | seccomp |

`x86_engines_are_confined` checks interp, jit and xjit on x86_64: each
prints its sandbox line, a call off the list ends the run with 159, and the
escape fixture gets nowhere. (xjit's entry gets no environment, so the
fixture stops before attacking; interp attacks and fails to reach host code.)

They pass as root in privileged Docker (every layer) and as uid 10001 in
plain Docker (no user namespace), both on the M3 Max, and as an ordinary
user on a Graviton4 Ubuntu 24.04 lab box (AppArmor refuses the user
namespace). With `SABLE_SANDBOX=off` the native, sim and zygote cases
escape (the fixture reads /etc/passwd), which shows the tests can fail.

### Cost

Measured on c8g.4xlarge (Graviton4, Ubuntu 24.04, Linux 7.0), on and off
interleaved:

- **Trap path** (`fixtures/sim/bench/trapbench.c`, medians of five): a Mach
  trap round trip 1293 ns on, 1287 ns off; `getppid` 1603 vs 1592 ns;
  `kevent` with nothing ready 2250 vs 2231 ns. That is under 1%.
- **Confining a launch**: 1.3-1.6 ms for the user-namespace probe (a fork,
  paid even where it is refused) and 0.2-0.4 ms for Landlock, mseal and
  seccomp.
- **SandboxDemo** (lab bar script, two pairs, load under 1): warm launch
  654/650 ms on vs 650/648 ms off; cold 4.12 s both; tap to frame p50
  25.2 ms both, p99 41-50 ms both; full animation 60-61 fps both; 360 MB PSS
  both. UIKitTemplate's first frame: 397.7 ms on vs 397.3 ms off (six
  launches each).

## The product layer

### Exposure

- **Loopback by default.** `sabled` listens on `127.0.0.1:7480`. It speaks
  plain HTTP, so it refuses any other address unless given
  `--insecure-plain-http`. Remote access goes through a TLS front (the image
  runs nginx with OpenSSL 3.5: TLS 1.3, AES-256-GCM or ChaCha20-Poly1305,
  X25519MLKEM768 or SecP384r1MLKEM1024 key exchange, ML-DSA-65 certificates
  with a P-384 chain for clients without ML-DSA)
  or an SSH tunnel ([deploy.md](deploy.md#remote-access)). Sable's own code
  has no TLS or cryptography.
- **Any other address needs a bearer token,** or the daemon refuses to start:
  set `SABLE_TOKEN` (16 or more characters), or pass `--token generate` to
  write a random one to `$SABLE_HOME/token` (mode 0600). It comes from
  `/dev/urandom`; if that can't be read, generation fails rather than falling
  back to anything guessable. The token is compared in constant time. It is
  accepted only in the `Authorization` header or, for the browser pages, an
  `HttpOnly; Secure; SameSite=Strict` cookie that counts only from the
  daemon's own origin; never in a URL. Only `GET /v1/health`, `/` and
  `/dashboard` (static pages) are open without it.
- **Only loopback peers may name host paths.** Install-from-path, runtime
  import and `/v1/run` are refused (403) for any other peer, which uploads the
  `.zip`/`.ipa` instead. A request a proxy forwarded (`X-Forwarded-For`,
  `Forwarded`, `X-Forwarded-Proto`) counts as remote even though it arrives
  over loopback, and a daemon without a token refuses it outright.
  `SABLE_ALLOW_REMOTE_PATHS=1` lifts the path rule.
- **At most 256 connections** are served at once; beyond that, clients get 503.

### Limits

| Input | Limit | Code |
|---|---|---|
| HTTP request line, each header line | 8 KiB | `http::limits` |
| HTTP headers | 64 headers, 32 KiB, all within 10 s | `http::limits` |
| HTTP body held in memory (JSON, MCP) | 1 MiB; larger bodies get 413 | `http::limits::BODY` |
| App upload (`.zip`/`.ipa` body) | 4 GiB, spooled to `$SABLE_HOME/spool` and removed after the request | `http::limits::UPLOAD` |
| HTTP framing | `Content-Length` only (chunked gets 411); no duplicate length/host/auth headers, no folded headers, HTTP/1.0 or 1.1 | `http::parse_request` |
| JSON | nesting depth 64; finite numbers only | `json.rs` |
| MCP batch | 32 messages | `mcp.rs` |
| Plist | 16 MiB input, depth 32, 200,000 values, 64 MiB of produced text (binary plists can share references, so a small file could expand exponentially), checked lengths and offsets | `plist.rs` |
| Info.plist | 1 MiB, a regular file in the bundle | `daemon::read_app` |
| App executable | a regular file in the bundle (not a symlink), arm64 Mach-O | `daemon::read_app` |
| Zip | 100,000 entries; 8 GiB expanded in all, 2 GiB per entry; at most 1000x expansion for any entry over 1 MiB; no overlapping entries (quine/overlap bombs); no duplicate names; relative names without `..`, NUL or `\`; symlinks relative and inside the bundle, and nothing written through them; files created exclusively with mode 0644/0755; no zip64, encryption or multi-disk | `zip.rs` |
| Inflate | output bounded by the caller's expected size | `codec::inflate` |
| `.xip` | xar TOC at most 64 MiB, pbzx chunks at most 256 MiB, cpio names at most 4 KiB; the same path rules as zip; only selected paths are written | `xip.rs` |
| WebSocket client frames | masked, unfragmented, reserved bits clear, at most 64 KiB; control frames at most 125 bytes; key at most 64 bytes | `ws.rs` |
| Tap / long press | inside the screen; hold at most 10 s; waits at most 10 s for frames | `daemon.rs` |

### Fuzzing

`modules/sabled/src/fuzz.rs` is a deterministic mutational fuzzer that needs no
external crates or nightly toolchain. It starts from a seed corpus per target
and applies byte-level mutations: bit flips, interesting integers, inserts,
deletes, duplication, splicing and truncation. An input that produces a new
kind of outcome joins the corpus. Each target also checks invariants: JSON,
plist, base64 and deflate round trips; zip extraction staying inside its
directory with no setuid bits; PNG IDAT inflating to the right size; JPEG
markers. Panics, invariant failures and inputs slower than 2 s are failures,
and the failing input is saved.

Targets: `json`, `plist`, `inflate`, `zip`, `http`, `websocket`, `mcp`,
`base64`, `percent`, `png`, `jpeg`, `names`.

```sh
# Catch integer overflow too:
CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true \
  cargo run --release -p sabled --example fuzz -- all --seconds 60
```

`cargo test -p sabled` runs every target briefly with a fixed seed. It also
checks that the fuzzer finds a planted bug (the `canary` target), so a broken
harness cannot pass silently.

Results so far, with overflow checks on:

- macOS arm64, 90 s per target: about 570 million executions, no failures.
- linux/arm64 Docker, 30 s per target: about 237 million executions, no failures.

The fuzzer's feedback is coarse: it counts distinct outcomes, without
coverage instrumentation. The fixes made in this hardening pass came from
review: overflowing plist length arithmetic, exponential plist reference
expansion, zip overlap and symlink cases, unbounded in-memory bodies, chunked
bodies. Coverage-guided fuzzing (cargo-fuzz on nightly) is a sensible next
step.
