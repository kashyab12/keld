# Sable's libsystem_kernel, libsystem_platform and libsystem_pthread

A process on Apple's iOS Simulator loads almost everything from the simulator
runtime: dyld_sim, then libSystem, libdispatch, libobjc, Foundation, UIKit and
the rest from the runtime's shared cache. Three libraries come from the Mac
instead: dyld_sim opens `/usr/lib/system/libsystem_kernel.dylib`,
`libsystem_platform.dylib` and `libsystem_pthread.dylib` on the host, and the
runtime's `libsystem_sim_*_host` shims re-export them. They are the system
call layer, the low-level platform routines (string functions, atomics, locks,
setjmp) and pthreads.

A Linux server has no macOS. Sable provides its own three libraries: original
code under `modules/sable/libsystem` (MIT, like the rest of Sable), built for
arm64 iOS-simulator processes with open-source clang and lld. With them,
running Apple's runtime needs nothing from macOS. Users import the runtime
(and SDK) from their own Xcode, and nothing else.

## How it is used

- **Build:** `scripts/build-libsystem.sh` (clang and `rust-lld -flavor darwin`,
  no SDK, no headers but our own) writes `modules/sable/libsystem/bin/*.dylib`.
  The built images are committed, like the FirstFrame profile's. The dev
  container's Debian clang 14 builds them.
- **Embedded:** `sable` embeds the three images (`src/darwin/hostlibs.rs`).
  When dyld_sim opens one of the three paths (or the `_debug` variants), Sable
  redirects the open to a sealed, executable memfd holding the image. If the
  host forbids executable memfds (`vm.memfd_noexec=2`), it uses a private file
  in `$TMPDIR` named by the image's hash.
- **Comparisons:** `SABLE_SIM_HOST_LIBS=DIR` redirects to the files in DIR
  instead, for example copies of a Mac's `/usr/lib/system`. That is how the
  reference frames below are made. `sable runtime import --host-libs DIR`
  records such a directory for a runtime. Without it, imports copy nothing from
  macOS, and a runtime is ready without host libraries.

## What the runtime needs from them

`scripts/libsystem-inventory.py RUNTIME_ROOT LIBDIR NAME=LOG...` produces the
table at the end of this file. It reads the runtime in place, on the Mac.

- **Binds (static).** It reads every image in the iOS 27.2 (24B8117) simulator
  shared cache and resolves each undefined symbol through the cache's
  re-exports. Symbols that end in one of the three libraries are bound into
  them. So are flat-namespace lookups that only these libraries export: these
  are libSystem's initializer calls, such as `___libkernel_init`,
  `___pthread_init` and the atfork hooks. The cache binds **539** symbols in
  libsystem_kernel, **122** in libsystem_platform and **135** in
  libsystem_pthread. The test programs' own imports (the tools, both apps and
  Sable's agent) are all among them.
- **dyld_sim** imports nothing. It knows the five host paths and treats the
  files as overrides of the placeholder images in the cache, patching the
  cache's uses to whatever the files export. A symbol the file lacks is bound
  to `0xbad4007`: the process crashes only if it calls it. So Sable's libraries
  export every symbol in the table. The few without a real implementation log
  `sable libsystem: NAME is not implemented` and fail as the call's
  convention says (`ENOTSUP`, `KERN_NOT_SUPPORTED`).
- **Calls (dynamic).** `SABLE_LIBSYSTEM_TRACE=1 scripts/build-libsystem.sh`
  builds a variant that logs each function's first call. That covers C
  functions and syscall stubs; the hand-written assembly (memcpy, memset,
  setjmp, thread entry) is not traced. Across the five programs (the three
  milestone-1 tools, UIKitTemplate and SandboxDemo with a tap), 153 kernel,
  59 platform and 80 pthread functions were called; they are the table's
  columns.

## Implementation

**libsystem_kernel** (`kernel/`)

It exports every symbol the Simulator's libsystem_kernel exports (1,495; the
SDK's list has eight more that the runtime's library itself lacks, and so does
Sable's).

- About 560 BSD system call and Mach trap stubs come from `syscalls.tab`. A
  BSD stub does `mov x16, #N; svc #0x80`; a set carry flag branches to
  `cerror`, which stores the errno and returns -1. A cancellation point (any
  stub but the `_nocancel`/`$NOCANCEL` ones) that the kernel interrupted lets
  libpthread act on a pending cancel. A Mach trap stub does
  `mov x16, #-N; svc #0x80` and returns the `kern_return_t`.
- Calls with variadic arguments (`open`, `openat`, `fcntl`, `ioctl`,
  `sem_open`, `syscall`, ...) are in C or assembly, because Darwin arm64 passes
  variadic arguments on the stack. So are calls with two results (`pipe`,
  `__fork`, which caches and resets the pid), calls that take a value by
  pointer (`sigsuspend`), and the wrappers that check arguments first
  (`mmap`'s `len == 0` and `MAP_PRIVATE`/`MAP_SHARED` checks, with
  `MAP_UNIX03` for the kernel's own).
- `errno` is per thread: TSD slot 1 points at the thread's `err_no`, and the
  process global is used before libpthread sets that up.
- `mach_msg` and every MIG client use `mach_msg2` (trap 47) with XNU's
  register layout and send kind: `MQ_CALL` for user ports, `KOBJECT_CALL` for
  kernel objects (XNU kills a process that mixes them up), and XNU's retry
  rules after `SEND_INTERRUPTED`/`RCV_INTERRUPTED`.
- 312 MIG client routines are generated (`scripts/libsystem-mig-gen.py`) from
  `mig.spec`, the request and reply layouts `scripts/libsystem-mig-spec.py`
  reads from the macOS SDK's MIG headers and checks with a compiled probe
  (offsets and sizes only). On LP64 the `vm_*` names are the `mach_vm_*`
  routines; `mach_ports_register`/`lookup` use the kernel's three-port form.
  Calls that have a trap (`mach_port_allocate`, `mach_vm_allocate`, ...) try
  it and, for a target it cannot resolve (`MACH_SEND_INVALID_DEST`), send the
  MIG message, as Apple's do.
- `mach_error_string` and `mach_error_type` answer from tables generated
  (`scripts/libsystem-mach-errors.py`) from what the Simulator's library
  answers across the error space (`conformance/probes/mach_errors.c`).
- Time comes from the commpage: `mach_absolute_time` (and the approximate and
  continuous variants) reads the counter the commpage names and adds the
  offsets, with the kernel trap when the commpage has none.
- Data: `NDR_record`, `mach_task_self_`, `bootstrap_port`,
  `vm_page_size`/`mask`/`shift` (16 KiB, from the commpage), the kernel page
  variants, `__syscall_logger`, `_os_alloc_once_table` (128 `{once, ptr}` slots
  that clients read inline), `_mach_errors`, `_current_pid`, and a version
  number and string that name Sable's library, not Apple's.
- Also: libproc on `proc_info` (the call numbers and flavors, with Apple's
  buffer-size checks), posix_spawn attribute objects with every getter and
  setter, the special-port names, `abort_with_reason`/`payload`, iopolicy,
  `utimensat`/`futimens`, vouchers (through libdispatch's hooks), work
  intervals, stackshot configurations, SFI, audit, snapshots, `exc_server`,
  `mach_msg_server*`, Skywalk nexus controllers and attributes (a Simulator app
  cannot open a channel, so the packet and buflet accessors check their
  argument and answer neutral values), and the Internet checksums.

**libsystem_platform** (`platform/`)

All 163 of the Simulator's exports.

- `memmove`/`memcpy`/`bcopy`, `memset`/`bzero` are in assembly, with 64-byte
  NEON loops. The other string routines are in C: `strlen` reads a word at a
  time, `memcmp` compares 8 bytes at a time. Then `memset_pattern4/8/16`,
  `fls`/`ffs`, and the `_platform_*` entry points libc uses.
- `OSAtomic*` (including `TestAndSet` with Apple's bit order, the
  `OSAtomicEnqueue`/`Dequeue` LIFO and the `OSAtomicFifo` queue), `OSSpinLock`,
  `os_unfair_lock` (plus recursive and `nospin`), `os_lock` with the six lock
  types, `_os_once`, `_os_alloc_once`, `os_sync_wait_on_address*`,
  `os_semaphore`. Everything blocks on ulock. Misuse (unlocking a lock another
  thread holds, resetting an unfinished once) ends the process as Apple's
  library does: terminated with a libsystem reason.
- `setjmp`/`longjmp`, `_setjmp`/`_longjmp`, `sigsetjmp`/`siglongjmp` (fp, lr and
  sp stored XORed with the pointer-munge token), `getcontext`/`setcontext`/
  `makecontext`/`swapcontext`, the `_sigtramp` signal trampoline with
  `__platform_sigaction`, `sys_icache_invalidate` (line size from the
  commpage: XNU does not let user code read `CTR_EL0`), `sys_dcache_flush`,
  `sys_cache_control`.
- `_simple_*`: an async-signal-safe printf with the conversions Apple's knows
  (`%c %s %d %i %u %x %X %o %p %%`, a `0` flag, a width, `l`/`ll`; anything
  else after `%` prints as itself), growable strings, `_simple_getenv`, and
  simple ASL messages sent to syslogd's socket, if there is one. The
  `os_log_simple` helpers (logd's wire format is not used: Sable runs no logd).
- `os_security_config_get*` and `os_script_config_storage`.

**libsystem_pthread** (`pthread/`)

- Threads: `pthread_create` maps guard, stack, 12 KiB, then the pthread, and
  starts the thread with `bsdthread_create`. `thread_start` runs it, and
  `pthread_exit` runs cleanup handlers and TSD destructors. Detached threads
  free themselves through `bsdthread_terminate`. A joinable thread signals a
  semaphore once it is off its stack, and the joiner then unmaps it.
- Keys: static keys below 256 (the system libraries'), dynamic keys from 256
  up to 767. Plus `pthread_once`, the attribute calls, scheduling parameters
  (recorded; Sable's scheduler ignores them), cancellation state,
  `pthread_kill`/`sigmask`, names, thread ids, stack queries, atfork handlers,
  introspection hooks, dependencies.
- Mutexes: an owner-port lock word on ulock, with normal, error-checking and
  recursive types and the static initializers' signatures. Condition variables
  use a sequence word. Read-write locks use a reader count plus writer bit.
- QoS: `pthread_priority_t` encode/decode, `qos_class_self`/`main`, the
  `_pthread_set_properties_self` and override calls (passed to `bsdthread_ctl`).
- The workqueue, as libdispatch drives it: `pthread_workqueue_setup` and the
  older `_pthread_workqueue_init*`, then `workq_open` and
  `WQOPS_SETUP_DISPATCH`. Thread requests go out with
  `WQOPS_QUEUE_REQTHREADS`. `start_wqthread` initializes a new workqueue
  thread's pthread (or reuses it), sets its priority, calls libdispatch's
  worker, kevent or workloop function, and hands the events back with
  `WQOPS_THREAD_RETURN`, `THREAD_KEVENT_RETURN` or `THREAD_WORKLOOP_RETURN`.
- `___chkstk_darwin` probes pages for large frames.
- All 206 of the Simulator's exports, among them the fork hooks, the
  introspection TSD accessors (only from a hook, for its thread), the
  legacy workqueue calls, `sigwait`, and cancellation: `pthread_cancel` marks
  the thread in the kernel too, condition waits and interrupted system calls
  are cancellation points, and `pthread_setcancelstate` tells the kernel.

### ABI notes (what is fixed, and why)

| fact | value | who depends on it |
|---|---|---|
| install names, platform | `/usr/lib/system/libsystem_{kernel,platform,pthread}.dylib`, arm64, iOS simulator 17.0 | dyld_sim (paths), the cache's `libsystem_sim_*_host` re-exports |
| TSD | `TPIDRRO_EL0` points at the thread's TSD array (Sable rewrites the instruction to read `TPIDR_EL0`); slots 0 self, 1 errno pointer, 2 MIG reply port, 3 thread port, 4 `pthread_priority_t`, 5 return-to-kernel, 7 pointer-munge token, 8 special reply port | libdispatch, libobjc, libmalloc, Swift and others read slots inline |
| pthread layout | TSD at offset 0xe0; `__cleanup_stack` at offset 8 | Sable's loader (main-thread TSD is `pthread + 0xe0`); `pthread_cleanup_push` expands to code that uses offset 8 |
| `bsdthread_register` data | packed: `version`, `dispatch_queue_offset`, `main_qos` (u64), `tsd_offset` 24, `return_to_kernel_offset` 28, `mach_thread_self_offset` 32, `stack_addr_hint` 36, `mutex_default_policy` 44, `joinable_offset_bits` 48 | Sable's kernel (thread ports written into new threads' TSD) |
| thread entry | `thread_start(self, kport, fun, arg, stack, flags)`; `start_wqthread(self, kport, stackaddr, keventlist, flags, nkevents)`; workqueue pthread at stack + 512 KiB + guard + 12 KiB; up to 16 `kevent_qos_s` (72 bytes) just below it; the workloop id 8 bytes below the list | Sable's `bsdthread_create` and workqueue |
| workqueue flags | `PRIO_MASK 0xfff` (thread QoS), `PRIO_QOS 0x4000`, `PRIO_SCHED 0x8000`, `OVERCOMMIT 0x10000`, `REUSE 0x20000`, `KEVENT 0x80000`, `EVENT_MANAGER 0x100000`, `WORKLOOP 0x400000` | kernel to pthread |
| `pthread_priority_t` | QoS bit `1 << (qos - 1 + 8)`, relative priority stored as `relpri - 1` in the low byte, flags in the top byte (`OVERCOMMIT 0x80000000`, `SCHED_PRI 0x20000000`, `EVENT_MANAGER 0x02000000`, `NEEDS_UNBIND 0x01000000`). A kevent thread's TSD slot 4 holds `NEEDS_UNBIND`, and the event manager's `EVENT_MANAGER` | libdispatch tells the event manager apart by slot 4 |
| `pthread_workqueue_config` | `{u32 flags, u32 version (2), kevent_cb, workloop_cb, workq_cb, queue_serialno_offs, queue_label_offs}`, 48 bytes | libdispatch (read from its call site) |
| opaque types | sizes and signatures from `pthread_impl.h`: mutex 64 bytes (`0x32AAABA7` static, `...A1` error-checking, `...A2` recursive, `...A3` first-fit), cond 48 (`0x3CB0B1BB`), rwlock 200 (`0x2DA8B3B4`), once 16 (`0x30B1BCBA`), attr 64; `PTHREAD_CREATE_JOINABLE` 1, `DETACHED` 2, `INHERIT_SCHED` 1 | clients' static initializers |
| `os_unfair_lock` | 32-bit owner thread port; port names end in binary 11, and the lock clears bit 0 while waiters may be blocked (`UL_UNFAIR_LOCK`) | only these libraries interpret it |
| `os_once`, `os_alloc_once` | done is `~0l`; table slots `{long once; void *ptr}` | inline fast paths in clients |
| errors | BSD: carry flag, errno in x0, wrapper returns -1; Mach: `kern_return_t` in x0; ulock with `ULF_NO_ERRNO` returns `-errno` | Sable's kernel |
| commpage | capabilities 0x010, page shift 0x025, timebase offset 0x088, continuous offset 0x098, boot time 0x0A0 at `0xF_FFFF_C000` | Sable fills it (`commpage.rs`) |
| signatures | e.g. `uint64_t mach_boottime_usec(void)`, `os_security_config_get_for_task(task, uint64_t *)`, `_simple_vesprintf(b, esc, fmt, ap)`, `__platform_sigaction(sig, act, oact)` | callers in the cache |

Where these facts come from: public headers (syscall and trap numbers, as in
`names.rs`; constants; structure sizes), the runtime's own call sites (the
workqueue config, read from libdispatch's code), and in a handful of cases a
disassembly of the Mac's library to confirm a signature (for example
`mach_boottime_usec` takes no argument). No Apple source or code was copied.
Apple's libpthread and libplatform sources (APSL) were not used.

### Behaviour that differs from Apple's libraries

The conformance tests below measure this. Where Sable's libraries still
differ from the Simulator's, it is in these ways:

- **Closer to the real Simulator than Apple's under Sable.** The probe fixture
  prints the same as on the real Simulator. Run under Sable with Apple's host
  libraries, it differs in several places, because those libraries rely on
  kernel data Sable's kernel does not provide (`qos_class_main`, scheduler
  priorities, an error-checking mutex's first lock, the main thread's id).
- **Port names.** The libraries allocate their ports (MIG reply ports,
  semaphores) in a different order, so names such as `mig_get_reply_port()`'s
  differ (0x603 where Apple's gives 0x403). Nothing may depend on a port name.
- **Layouts of opaque objects.** `pthread_attr_t`, `pthread_mutexattr_t`,
  `jmp_buf` and the like hold the same information in Sable's own layout; only
  the static initializers' signatures and sizes are fixed (the ABI table).
- **Privileged and unused interfaces.** Personas, coalitions, zone debugging
  (`mach_zone_*`), Mach eventlinks and a few others need privileges or kernel
  routines the SDK does not describe; they fail, with error numbers that do
  not always match Apple's. Skywalk packets and buflets (unreachable without
  a channel) answer neutral values.
- **Crash kind on some bad pointers.** Where both libraries fault on a bad
  pointer, the signal sometimes differs (SIGSEGV where Apple's gives SIGBUS).
- **JIT write protection.** `pthread_jit_write_protect_np` does nothing:
  `MAP_JIT` pages are writable and executable under Sable. On real XNU, a
  JIT that relies on the switch would fault.
- `pthread_create_suspended_np` is not implemented (it logs and fails), and
  `posix_spawn` passes its kernel's error back (Sable has one process); its
  file actions are counted but not recorded.
- The string and memory routines are simple, not tuned per CPU like Apple's.

## Conformance

`scripts/libsystem-conformance.py` compares Sable's three libraries with
Apple's on the real Simulator, on a Mac with Xcode: the same test programs run
in the Simulator with Apple's libraries and with Sable's (signed copies,
through `SIMCTL_CHILD_DYLD_LIBRARY_PATH`), so both run on XNU and only the
libraries differ. Two programs (`modules/sable/libsystem/conformance`):

- **generic.c** looks up every export of the SDK's list in the library's own
  image. A datum is compared by its first bytes. A function is called in a
  forked child under four argument profiles (all zero, all -1, each argument a
  pointer to its own zeroed buffer, and the caller's own task, thread, host
  or pthread first), with 16 integer arguments (8 on the stack, where Darwin
  passes variadic arguments). Each call reports its result, errno, a hash of
  what it wrote into the buffers, or the signal that ended it, or a timeout.
  Apple's and Sable's runs are each made twice; a result that changes between
  two runs of the same library (pids, addresses, times) is compared by class
  (0, -1, a positive number, a `kern_return_t`, the errno, the signal).
  `profiles.txt` names the calls never made (they act on other processes, or
  are initializers and thread entry points), the functions without a result
  (x0 is not compared) and the clocks.
- **semantic.c** gives chosen inputs to the functions where a profile says
  little, and prints lines that do not depend on addresses or time: the
  iopolicy table, `mach_error_string` and `mach_error`, `mach_msg_priority`
  encoding, the special-port tables, `mmap`'s argument checks, the QoS and
  scheduler-priority encodings, string functions on many lengths and
  alignments, atomics and queues, locks, setjmp and contexts, `_simple_sprintf`
  per conversion, and threading: `pthread_once` with 16 threads at once, 8
  threads contending for a mutex, mutex types and their errors, producers and
  consumers on a condition variable, timed waits, read-write locks with
  concurrent readers and writers, TSD destructors that set their key again,
  cancellation (in a condition wait, with cancellation disabled, in `sleep`),
  join and detach errors, attributes and their limits, and `sigwait`.

On the lab's EC2 Mac host (mac-m4.metal, Apple M4, macOS 26.7.3, Xcode 27.2,
iOS 27.2 24B8117, commit 94fcc4d;
[evidence](../evidence/libsystem/2026-11-30-mac-m4-conformance.md)):

| library | Apple exports | Sable exports | called or read | identical in every profile | not called | in semantic tests | identical there |
|---|---|---|---|---|---|---|---|
| libsystem_kernel | 1,495 | 1,495 | 1,464 | 1,296 (89%) | 31 | 53 | 53 |
| libsystem_platform | 163 | 163 | 162 | 146 (90%) | 1 | 68 | 68 |
| libsystem_pthread | 206 | 206 | 198 | 175 (88%) | 8 | 75 | 75 |

The semantic part prints 1,935 lines, identical with both libraries. Besides
semantic.c it runs the store probe (`fixtures/sim/store_tool.m`: SQLite with a
rollback journal and with WAL, then Core Data saving and fetching), the build
corpus's SwiftDataTemplate (built with xcodebuild, launched: it keeps running
and creates a non-empty store) and the runtime's `launchctl`. The
evidence file lists every remaining difference; they fall in the categories
above.

The tests found, and the libraries now fix: the iopolicy command numbers, the
`bsdthread_ctl` QoS-override command numbers, the cancel-state constants (and
cancellation of a thread blocked in a condition wait, which never woke), the
kernel's three-port `mach_ports_register`, the LP64 `vm_*` routines, poly
dispositions in MIG requests, `mach_msg_priority_t` and the
workqueue-priority encodings, `CTR_EL0` (which XNU does not let user code
read), `mach_msg_destroy` freeing out-of-line memory whose `deallocate` flag is
clear (libxpc owns such regions; XNU killed `launchctl` with a VM guard), and
many argument checks. Fixing them also made `foundation_tool`,
which hung on real XNU with Sable's libraries, print what it prints with
Apple's.

## Results

`scripts/real-runtime.sh` on the Mac (iOS 27.2 24B8117, OrbStack Linux arm64):

1. The fixtures are built with the iphonesimulator SDK and run on the real
   Simulator; their output must equal the committed `.expected` files.
2. The milestone-2 apps and Sable's agent are built. A first container,
   with the Mac's three host libraries mounted for this comparison only,
   records each app's first frame, and its settled frame after a tap
   (SandboxDemo's "+", which takes the counter from 0 to 1).
3. A second container gets the runtime, the binaries and the device type's
   plists, and no macOS file. `tests/real_runtime.rs` checks that by scanning
   every file outside the runtime for Mach-O headers built for macOS or Mac
   Catalyst, and that `SABLE_SIM_HOST_LIBS` is unset. The runtime itself ships
   one macOS-platform file, `usr/lib/system/host/liblaunch_sim.dylib`, which
   Sable does not load. Then:
   - `foundation_tool`, `runloop_tool` and `libsystem_probe` print exactly what
     the real Simulator prints;
   - UIKitTemplate and SandboxDemo render first and tapped frames equal, byte
     for byte, to step 2's (1206×2622 BGRA, 12,648,528 bytes each);
   - UIKit dispatches the tap's touch-down and touch-up in both apps, and
     SandboxDemo's frame changes.

Result: passes (2 tests, on commit 2d0818c; the scan covered 28,485 files outside the runtime). In
20 back-to-back runs of each of the three tools, every output was correct.
Sable's kernel-call counts for `foundation_tool` match those with Apple's
libraries, except for the `mach_msg` trap kind, the join semaphore and
scheduling noise in workqueue and ulock counts.

Time, on a shared Mac under heavy load from other work. These numbers are
rough, and they were not repeated on a quiet machine.

| measure | Apple's host libraries | Sable's |
|---|---|---|
| `foundation_tool`, wall, median of 5 (load 33 to 190) | 0.45 s | 0.71 s |
| `runloop_tool`, wall, median of 5 | 0.55 s | 0.83 s |
| `libsystem_probe`, wall, median of 5 | 0.56 s | 0.97 s |
| UIKitTemplate, launch to first frame, median of 5 | 6.4 s | 7.1 s |
| SandboxDemo, launch to first frame, median of 5 | 7.2 s | 7.3 s |
| `foundation_tool`, CPU (user + sys), 2 runs each, alternating | 0.97 s, 0.65 s | 0.66 s, 0.50 s |

The CPU times show no extra cost. The wall-time gap moved with the machine's
load during the run. Two attempts to repeat the measurement were stopped when
the Docker VM was killed (load average above 600).

### On a stock Graviton server with no macOS files

`lab up graviton --clean` (scripts/lab, docs/lab.md): a c8g.4xlarge (Graviton4,
Neoverse V2, Ubuntu 24.04, kernel 7.0, 4 KiB pages) with a fresh data volume
that received only the iOS 27.2 runtime root, the agent and apps built on the
lab's Mac host, device-type plists, the four fixture binaries and the
reference frames (raw pixels, recorded with the Mac's host libraries on
another lab box). The box was scanned before the tests: 112,558 files outside
the runtime, no macOS or Mac Catalyst Mach-O, no device-type executable, no
`/usr/lib/system`; the only files named like the host libraries are Sable's
own, in its source tree. On commit 4a04bb1 (main plus the lab change),
`real_runtime` (2 tests) and `zygote` (3 tests) pass there with
`SABLE_REQUIRE_NO_MACOS=1`: the three tools print what the Simulator prints,
UIKitTemplate's and SandboxDemo's first and tapped frames equal the reference
byte for byte, the taps reach UIKit, and the fork server gives the same results.

### Persistent stores (SQLite, Core Data, SwiftData)

Apps that keep a SQLite store (directly, or through Core Data or SwiftData)
could not use it under Sable: SwiftDataTemplate exited with
`SQLITE_CANTOPEN`, SimpleLogin's Core Data store stayed a 0-byte file, and WAL
mode silently stayed a rollback journal. The causes were in Sable's kernel:

- `statfs` wrote the filesystem type over `f_fstypename`, so SQLite saw an
  unknown filesystem and fell back to proxy locking (a lock file in
  `sqliteplocks`, no WAL shared memory). It now reports a local, journaled APFS
  volume at Darwin's offsets.
- `fcntl` record locks (`F_GETLK`/`F_SETLK`/`F_SETLKW`) answered success without
  locking, and open-file-description locks (`F_OFD_*`, which Apple's SQLite
  uses) were refused. Both are now the host's own locks (the sandbox allows
  those commands), so two connections to one file exclude each other as on XNU.
- `getattrlist`, `fgetattrlist` and `getattrlistat` were refused, so Foundation
  read a file size of 0. They are implemented from the host's stat and statfs
  (`src/darwin/attrlist.rs`).
- `guarded_close_np` (descriptors leaked), `guarded_write_np`/`pwrite_np`,
  `utimes`/`futimes`, `F_SETCONFINED` and the `mach_vm_purgable_control` trap
  were missing.

`store_tool` now prints under Sable exactly what it prints on the Simulator
(it is a `real_runtime` fixture); SwiftDataTemplate creates
`Library/Application Support/default.store` with its `-wal` and `-shm`;
SimpleLogin's store is 40 KB with its schema.

### Real apps and other iOS versions

Under Sable (linux/arm64 Docker on the Mac), with Sable's libraries and, for
comparison, the Mac's:

| app (from the build corpus) | Sable's libraries | the Mac's libraries |
|---|---|---|
| SimpleLogin | renders, and redraws after a tap | aborts at launch (an assertion in SCNetworkReachability) |
| Hackers | renders (1,296 frames in 100 s), and redraws after a tap | renders (1,279 frames), and redraws after a tap |
| Zeitgeist | aborts at launch in AttributeGraph | the same abort |

The apps reached three kernel calls Sable did not have; it now does:
`fchown` (a change to the owner and group a file already has succeeds,
anything else is `EPERM`), `guarded_open_np` (an open; guards are not
enforced) and `host_statistics`.

`foundation_tool`, `runloop_tool` and `libsystem_probe` print exactly what the
iOS 27.2 Simulator prints under every runtime the Mac has: iOS 26.5 (23F73),
27.0 (24A434), 27.1 (24A94425) and 27.2 (24B8117 and 24B91016s).

## Inventory

Columns: the library; the symbol (as dyld names it); how many images in the
shared cache bind it; and, for each test program, whether the traced build
saw it called. Data symbols and hand-written assembly have no call marks.
Rows with 0 images are calls between Sable's own three libraries.

| library | symbol | cache images binding it | foundation_tool | runloop_tool | libsystem_probe | UIKitTemplate | SandboxDemo |
|---|---|---|---|---|---|---|---|
| kernel | `_NDR_record` | 31 |  |  |  |  |  |
| kernel | `___bsdthread_create` | 0 |  | x | x | x | x |
| kernel | `___bsdthread_ctl` | 0 |  | x |  | x | x |
| kernel | `___bsdthread_register` | 0 | x | x | x | x | x |
| kernel | `___bsdthread_terminate` | 0 |  | x | x | x | x |
| kernel | `___carbon_delete` | 1 |  |  |  |  |  |
| kernel | `___chmod_extended` | 1 |  |  |  |  |  |
| kernel | `___commpage_gettimeofday` | 1 | x | x | x | x | x |
| kernel | `___copyfile` | 1 |  |  |  |  |  |
| kernel | `___darwin_check_fd_set_overflow` | 16 |  |  |  |  |  |
| kernel | `___error` | 381 | x | x | x | x | x |
| kernel | `___exit` | 1 |  |  |  |  |  |
| kernel | `___fchmod_extended` | 1 |  |  |  |  |  |
| kernel | `___fcntl` | 1 |  |  |  |  |  |
| kernel | `___fcntl_nocancel` | 1 |  |  |  |  |  |
| kernel | `___fork` | 1 |  |  |  |  |  |
| kernel | `___fstat64_extended` | 1 |  |  |  |  |  |
| kernel | `___getdirentries64` | 1 | x |  |  | x | x |
| kernel | `___getlogin` | 1 |  |  |  |  |  |
| kernel | `___getpid` | 0 | x | x | x | x | x |
| kernel | `___gettimeofday` | 2 |  |  |  |  |  |
| kernel | `___initgroups` | 1 |  |  |  |  |  |
| kernel | `___kill` | 1 |  |  |  |  |  |
| kernel | `___libkernel_init` | 1 | x | x | x | x | x |
| kernel | `___libkernel_voucher_init` | 1 | x | x | x | x | x |
| kernel | `___lstat64_extended` | 1 |  |  |  |  |  |
| kernel | `___mac_syscall` | 1 |  |  |  |  |  |
| kernel | `___mkdir_extended` | 1 |  |  |  |  |  |
| kernel | `___mkfifo_extended` | 1 |  |  |  |  |  |
| kernel | `___mmap` | 1 |  |  |  |  |  |
| kernel | `___open` | 1 |  |  |  |  |  |
| kernel | `___open_extended` | 1 |  |  |  |  |  |
| kernel | `___open_nocancel` | 1 |  |  |  |  |  |
| kernel | `___pthread_fchdir` | 1 |  |  |  |  |  |
| kernel | `___recvfrom` | 1 |  |  |  |  |  |
| kernel | `___recvfrom_nocancel` | 1 |  |  |  |  |  |
| kernel | `___sandbox_ms` | 2 | x |  |  | x | x |
| kernel | `___semwait_signal` | 1 |  |  | x | x | x |
| kernel | `___semwait_signal_nocancel` | 1 |  |  |  |  |  |
| kernel | `___sendto` | 2 |  | x |  |  |  |
| kernel | `___sendto_nocancel` | 1 |  |  |  |  |  |
| kernel | `___setlogin` | 1 |  |  |  |  |  |
| kernel | `___settimeofday` | 1 |  |  |  |  |  |
| kernel | `___sigaltstack` | 1 |  |  |  |  |  |
| kernel | `___stat64_extended` | 1 |  |  |  |  |  |
| kernel | `___syscall_logger` | 2 |  |  |  |  |  |
| kernel | `___sysctl` | 1 | x | x | x | x | x |
| kernel | `___thread_selfid` | 0 | x | x | x | x | x |
| kernel | `___thread_selfusage` | 1 |  |  |  |  |  |
| kernel | `___ulock_wait` | 9 | x |  |  | x | x |
| kernel | `___ulock_wait2` | 1 |  |  |  |  |  |
| kernel | `___ulock_wake` | 10 | x |  |  | x | x |
| kernel | `___umask_extended` | 1 |  |  |  |  |  |
| kernel | `___wait4` | 1 |  |  |  |  |  |
| kernel | `___wait4_nocancel` | 1 |  |  |  |  |  |
| kernel | `___workq_kernreturn` | 0 | x | x | x | x | x |
| kernel | `___workq_open` | 0 | x | x | x | x | x |
| kernel | `__exit` | 19 |  |  |  |  |  |
| kernel | `__get_cpu_capabilities` | 9 |  |  |  |  |  |
| kernel | `__mach_fork_child` | 1 |  |  |  |  |  |
| kernel | `__os_alloc_once_table` | 6 |  |  |  |  |  |
| kernel | `_abort_with_payload` | 4 |  |  |  |  |  |
| kernel | `_abort_with_reason` | 17 |  |  |  |  |  |
| kernel | `_accept` | 14 |  | x |  |  |  |
| kernel | `_accept$NOCANCEL` | 1 |  |  |  |  |  |
| kernel | `_access` | 77 | x | x | x | x | x |
| kernel | `_accessx_np` | 2 |  |  |  |  |  |
| kernel | `_aio_cancel` | 1 |  |  |  |  |  |
| kernel | `_aio_error` | 1 |  |  |  |  |  |
| kernel | `_aio_read` | 1 |  |  |  |  |  |
| kernel | `_aio_return` | 1 |  |  |  |  |  |
| kernel | `_aio_suspend` | 1 |  |  |  |  |  |
| kernel | `_aio_write` | 1 |  |  |  |  |  |
| kernel | `_audit` | 1 |  |  |  |  |  |
| kernel | `_audit_session_self` | 4 |  |  |  |  |  |
| kernel | `_auditon` | 2 |  |  |  |  |  |
| kernel | `_bind` | 20 |  | x |  |  |  |
| kernel | `_bootstrap_port` | 38 |  |  |  |  |  |
| kernel | `_change_fdguard_np` | 8 |  |  |  |  |  |
| kernel | `_chdir` | 9 |  |  |  |  |  |
| kernel | `_chflags` | 7 |  |  |  |  |  |
| kernel | `_chmod` | 36 |  |  |  |  |  |
| kernel | `_chown` | 14 |  |  |  |  |  |
| kernel | `_clock_get_time` | 2 |  |  |  |  |  |
| kernel | `_clonefile` | 13 |  |  |  |  |  |
| kernel | `_clonefileat` | 2 |  |  |  |  |  |
| kernel | `_close` | 312 | x | x | x | x | x |
| kernel | `_close$NOCANCEL` | 7 | x |  |  | x | x |
| kernel | `_connect` | 24 | x | x | x | x | x |
| kernel | `_connect$NOCANCEL` | 2 |  |  |  |  |  |
| kernel | `_csops` | 2 | x | x | x | x | x |
| kernel | `_csops_audittoken` | 2 | x |  |  | x | x |
| kernel | `_csr_check` | 6 |  |  |  |  |  |
| kernel | `_dup` | 40 |  |  |  |  |  |
| kernel | `_dup2` | 14 |  |  |  |  |  |
| kernel | `_execve` | 3 |  |  |  |  |  |
| kernel | `_faccessat` | 6 |  |  |  |  | x |
| kernel | `_fchdir` | 2 |  |  |  |  |  |
| kernel | `_fchflags` | 9 |  |  |  |  |  |
| kernel | `_fchmod` | 33 |  |  |  |  |  |
| kernel | `_fchmodat` | 7 |  |  |  |  |  |
| kernel | `_fchown` | 18 |  |  |  |  | x |
| kernel | `_fchownat` | 2 |  |  |  |  |  |
| kernel | `_fclonefileat` | 3 |  |  |  |  |  |
| kernel | `_fcntl` | 125 | x | x | x | x | x |
| kernel | `_fcntl$NOCANCEL` | 6 | x |  |  | x | x |
| kernel | `_ffsctl` | 7 |  |  |  |  |  |
| kernel | `_fgetattrlist` | 18 |  |  |  |  |  |
| kernel | `_fgetxattr` | 23 |  |  |  |  |  |
| kernel | `_fileport_makefd` | 4 |  |  |  |  |  |
| kernel | `_fileport_makeport` | 4 |  |  |  |  |  |
| kernel | `_flistxattr` | 11 |  |  |  |  |  |
| kernel | `_flock` | 39 |  |  |  |  |  |
| kernel | `_fpathconf` | 7 |  |  |  |  |  |
| kernel | `_fremovexattr` | 17 |  |  |  |  |  |
| kernel | `_fs_snapshot_create` | 1 |  |  |  |  |  |
| kernel | `_fs_snapshot_delete` | 1 |  |  |  |  |  |
| kernel | `_fs_snapshot_list` | 1 |  |  |  |  |  |
| kernel | `_fsctl` | 12 |  |  |  |  |  |
| kernel | `_fsetattrlist` | 6 |  |  |  |  |  |
| kernel | `_fsetxattr` | 29 |  |  |  |  |  |
| kernel | `_fsgetpath` | 11 |  |  |  |  |  |
| kernel | `_fstat` | 170 | x | x | x | x | x |
| kernel | `_fstatat` | 21 |  |  |  |  | x |
| kernel | `_fstatfs` | 23 |  |  |  |  |  |
| kernel | `_fstatfs_ext` | 1 |  |  |  |  |  |
| kernel | `_fsync` | 35 |  |  |  |  | x |
| kernel | `_fsync$NOCANCEL` | 2 |  |  |  |  |  |
| kernel | `_ftruncate` | 74 |  |  |  |  |  |
| kernel | `_futimes` | 6 |  |  |  |  |  |
| kernel | `_getattrlist` | 43 | x | x | x | x | x |
| kernel | `_getattrlistat` | 3 |  |  |  |  |  |
| kernel | `_getattrlistbulk` | 13 |  |  |  |  |  |
| kernel | `_getaudit_addr` | 3 |  |  |  |  |  |
| kernel | `_getdtablesize` | 2 |  |  |  |  |  |
| kernel | `_getegid` | 20 | x | x | x | x | x |
| kernel | `_getentropy` | 3 | x | x | x | x | x |
| kernel | `_geteuid` | 88 | x | x | x | x | x |
| kernel | `_getfsstat` | 6 |  |  |  |  |  |
| kernel | `_getgid` | 15 |  |  |  |  |  |
| kernel | `_getgroups` | 3 |  |  |  |  |  |
| kernel | `_gethostuuid` | 13 |  |  |  |  |  |
| kernel | `_getiopolicy_np` | 9 |  |  |  |  |  |
| kernel | `_getpeername` | 14 |  |  |  |  |  |
| kernel | `_getpgid` | 1 |  |  |  |  |  |
| kernel | `_getpgrp` | 3 |  |  |  |  |  |
| kernel | `_getpid` | 311 | x | x | x | x | x |
| kernel | `_getppid` | 5 |  |  |  |  |  |
| kernel | `_getpriority` | 5 |  |  |  |  |  |
| kernel | `_getrlimit` | 18 |  |  |  | x | x |
| kernel | `_getrusage` | 11 |  |  |  |  |  |
| kernel | `_getsid` | 1 |  |  |  |  |  |
| kernel | `_getsockname` | 21 |  | x |  |  |  |
| kernel | `_getsockopt` | 18 |  |  |  |  |  |
| kernel | `_getuid` | 108 | x | x | x | x | x |
| kernel | `_getxattr` | 57 |  |  |  |  |  |
| kernel | `_guarded_close_np` | 9 |  |  |  |  |  |
| kernel | `_guarded_open_np` | 2 |  |  |  |  |  |
| kernel | `_guarded_pwrite_np` | 2 |  |  |  |  |  |
| kernel | `_guarded_write_np` | 1 |  |  |  |  |  |
| kernel | `_host_check_multiuser_mode` | 1 |  |  |  |  |  |
| kernel | `_host_create_mach_voucher` | 1 | x |  |  | x | x |
| kernel | `_host_get_clock_service` | 2 | x | x | x | x | x |
| kernel | `_host_get_exception_ports` | 1 |  |  |  |  |  |
| kernel | `_host_get_io_master` | 1 |  |  |  | x | x |
| kernel | `_host_get_special_port` | 2 | x |  |  | x | x |
| kernel | `_host_info` | 13 |  |  |  |  |  |
| kernel | `_host_page_size` | 2 |  |  |  |  |  |
| kernel | `_host_processor_info` | 1 |  |  |  |  |  |
| kernel | `_host_request_notification` | 1 |  |  |  |  |  |
| kernel | `_host_set_atm_diagnostic_flag` | 1 |  |  |  |  |  |
| kernel | `_host_set_exception_ports` | 1 |  |  |  |  |  |
| kernel | `_host_statistics` | 8 |  |  |  | x | x |
| kernel | `_host_statistics64` | 4 |  |  |  |  |  |
| kernel | `_ioctl` | 32 | x | x | x | x | x |
| kernel | `_issetugid` | 20 | x | x | x | x | x |
| kernel | `_kas_info` | 1 |  |  |  |  |  |
| kernel | `_kdebug_is_enabled` | 19 |  | x |  | x | x |
| kernel | `_kdebug_trace` | 115 | x | x | x | x | x |
| kernel | `_kdebug_trace_string` | 5 |  |  |  |  |  |
| kernel | `_kevent` | 5 |  |  |  |  |  |
| kernel | `_kevent64` | 1 |  |  |  |  |  |
| kernel | `_kevent_id` | 1 | x |  |  | x | x |
| kernel | `_kevent_qos` | 2 | x | x |  | x | x |
| kernel | `_kext_request` | 1 |  |  |  |  |  |
| kernel | `_kill` | 21 |  |  |  |  |  |
| kernel | `_kpersona_find` | 1 |  |  |  |  |  |
| kernel | `_kpersona_find_by_type` | 4 |  |  |  |  |  |
| kernel | `_kpersona_get` | 1 |  |  |  |  |  |
| kernel | `_kpersona_getpath` | 2 |  |  |  |  |  |
| kernel | `_kpersona_info` | 8 |  |  |  |  |  |
| kernel | `_kpersona_pidinfo` | 3 |  |  |  |  |  |
| kernel | `_kqueue` | 6 |  |  |  |  |  |
| kernel | `_lchown` | 12 |  |  |  |  |  |
| kernel | `_ledger` | 3 |  |  |  |  |  |
| kernel | `_link` | 16 |  |  |  |  |  |
| kernel | `_linkat` | 3 |  |  |  |  |  |
| kernel | `_listen` | 15 |  | x |  |  |  |
| kernel | `_listxattr` | 18 |  |  |  |  |  |
| kernel | `_lseek` | 90 | x | x | x | x | x |
| kernel | `_lstat` | 69 | x |  |  | x | x |
| kernel | `_mach_absolute_time` | 240 | x | x | x | x | x |
| kernel | `_mach_approximate_time` | 5 | x |  |  | x | x |
| kernel | `_mach_boottime_usec` | 2 | x | x | x | x | x |
| kernel | `_mach_continuous_approximate_time` | 9 |  |  |  | x | x |
| kernel | `_mach_continuous_time` | 90 | x | x | x | x | x |
| kernel | `_mach_error` | 5 |  |  |  |  |  |
| kernel | `_mach_error_string` | 56 |  |  | x | x | x |
| kernel | `_mach_eventlink_associate` | 1 |  |  |  |  |  |
| kernel | `_mach_eventlink_create` | 1 |  |  |  |  |  |
| kernel | `_mach_eventlink_destroy` | 1 |  |  |  |  |  |
| kernel | `_mach_eventlink_disassociate` | 1 |  |  |  |  |  |
| kernel | `_mach_eventlink_signal` | 1 |  |  |  |  |  |
| kernel | `_mach_eventlink_signal_wait_until` | 1 |  |  |  |  |  |
| kernel | `_mach_eventlink_wait_until` | 1 |  |  |  |  |  |
| kernel | `_mach_generate_activity_id` | 1 |  |  |  | x | x |
| kernel | `_mach_get_times` | 22 | x | x |  | x | x |
| kernel | `_mach_host_self` | 29 | x | x | x | x | x |
| kernel | `_mach_make_memory_entry_64` | 17 |  |  |  |  |  |
| kernel | `_mach_memory_entry_ownership` | 9 |  |  |  |  |  |
| kernel | `_mach_memory_info` | 1 |  |  |  |  |  |
| kernel | `_mach_msg` | 46 | x | x | x | x | x |
| kernel | `_mach_msg2_internal` | 2 | x |  |  | x | x |
| kernel | `_mach_msg_destroy` | 35 | x |  |  | x | x |
| kernel | `_mach_msg_priority_encode` | 1 | x |  |  | x | x |
| kernel | `_mach_msg_receive` | 1 |  |  |  |  |  |
| kernel | `_mach_msg_send` | 1 |  |  |  |  |  |
| kernel | `_mach_msg_server_once` | 2 |  |  |  |  |  |
| kernel | `_mach_port_allocate` | 32 |  | x | x | x | x |
| kernel | `_mach_port_construct` | 12 | x | x | x | x | x |
| kernel | `_mach_port_deallocate` | 79 | x | x | x | x | x |
| kernel | `_mach_port_destroy` | 1 |  |  |  |  |  |
| kernel | `_mach_port_destruct` | 11 |  | x |  | x | x |
| kernel | `_mach_port_extract_member` | 1 |  | x |  | x | x |
| kernel | `_mach_port_extract_right` | 6 |  |  |  |  |  |
| kernel | `_mach_port_get_attributes` | 9 |  |  |  | x | x |
| kernel | `_mach_port_get_context` | 2 |  |  |  |  | x |
| kernel | `_mach_port_get_refs` | 5 |  |  |  |  |  |
| kernel | `_mach_port_guard` | 3 |  |  |  | x | x |
| kernel | `_mach_port_insert_member` | 1 |  | x |  | x | x |
| kernel | `_mach_port_insert_right` | 31 |  | x |  | x | x |
| kernel | `_mach_port_kernel_object` | 1 |  |  |  |  |  |
| kernel | `_mach_port_mod_refs` | 44 | x | x | x | x | x |
| kernel | `_mach_port_move_member` | 1 |  |  |  |  |  |
| kernel | `_mach_port_names` | 2 |  |  |  |  |  |
| kernel | `_mach_port_request_notification` | 14 | x | x |  | x | x |
| kernel | `_mach_port_set_attributes` | 16 |  |  |  | x | x |
| kernel | `_mach_port_set_context` | 1 |  |  |  |  |  |
| kernel | `_mach_port_set_mscount` | 1 |  |  |  |  |  |
| kernel | `_mach_port_type` | 13 |  | x | x | x | x |
| kernel | `_mach_port_unguard` | 2 |  |  |  |  |  |
| kernel | `_mach_ports_lookup` | 1 |  |  |  |  |  |
| kernel | `_mach_ports_register` | 1 |  |  |  |  |  |
| kernel | `_mach_task_is_self` | 2 | x | x | x | x | x |
| kernel | `_mach_task_self_` | 190 |  |  |  |  |  |
| kernel | `_mach_thread_self` | 15 |  |  |  |  |  |
| kernel | `_mach_timebase_info` | 222 | x | x | x | x | x |
| kernel | `_mach_vm_allocate` | 20 | x | x | x | x | x |
| kernel | `_mach_vm_copy` | 4 |  |  |  |  | x |
| kernel | `_mach_vm_deallocate` | 26 | x | x | x | x | x |
| kernel | `_mach_vm_map` | 16 | x | x | x | x | x |
| kernel | `_mach_vm_page_range_query` | 2 |  |  |  |  |  |
| kernel | `_mach_vm_protect` | 4 |  | x | x | x | x |
| kernel | `_mach_vm_purgable_control` | 4 |  |  |  |  |  |
| kernel | `_mach_vm_read` | 2 |  |  |  |  |  |
| kernel | `_mach_vm_read_overwrite` | 2 |  |  |  |  |  |
| kernel | `_mach_vm_region` | 4 |  |  |  |  |  |
| kernel | `_mach_vm_region_recurse` | 3 |  |  |  |  |  |
| kernel | `_mach_vm_remap` | 4 |  |  |  | x | x |
| kernel | `_mach_vm_remap_new` | 3 |  |  |  |  |  |
| kernel | `_mach_voucher_attr_command` | 1 |  |  |  |  |  |
| kernel | `_mach_voucher_deallocate` | 1 |  |  |  |  |  |
| kernel | `_mach_voucher_debug_info` | 1 |  |  |  |  |  |
| kernel | `_mach_wait_until` | 3 |  |  |  |  |  |
| kernel | `_madvise` | 34 | x | x | x | x | x |
| kernel | `_memorystatus_control` | 13 |  |  |  | x | x |
| kernel | `_mig_dealloc_reply_port` | 22 |  |  |  |  |  |
| kernel | `_mig_dealloc_special_reply_port` | 6 |  |  |  |  |  |
| kernel | `_mig_deallocate` | 9 |  |  |  |  |  |
| kernel | `_mig_get_reply_port` | 23 | x | x | x | x | x |
| kernel | `_mig_get_special_reply_port` | 6 |  |  |  | x | x |
| kernel | `_mig_put_reply_port` | 22 |  |  |  |  |  |
| kernel | `_mig_reply_setup` | 1 |  |  |  |  |  |
| kernel | `_mig_strncpy` | 7 |  |  |  | x | x |
| kernel | `_mig_strncpy_zerofill` | 7 |  |  |  | x | x |
| kernel | `_mincore` | 3 |  |  |  |  |  |
| kernel | `_mk_timer_arm` | 2 |  | x |  | x | x |
| kernel | `_mk_timer_arm_leeway` | 3 |  |  |  |  |  |
| kernel | `_mk_timer_cancel` | 4 |  | x |  | x | x |
| kernel | `_mk_timer_create` | 4 |  | x |  | x | x |
| kernel | `_mk_timer_destroy` | 4 |  | x |  |  | x |
| kernel | `_mkdir` | 69 |  |  |  |  | x |
| kernel | `_mkdirat` | 12 |  |  |  | x | x |
| kernel | `_mkfifo` | 3 |  |  |  |  |  |
| kernel | `_mkfifoat` | 1 |  |  |  |  |  |
| kernel | `_mknod` | 2 |  |  |  |  |  |
| kernel | `_mknodat` | 1 |  |  |  |  |  |
| kernel | `_mlock` | 12 |  |  |  |  |  |
| kernel | `_mmap` | 170 | x |  |  | x | x |
| kernel | `_mprotect` | 19 | x | x | x | x | x |
| kernel | `_mremap_encrypted` | 1 |  |  |  |  |  |
| kernel | `_msync` | 19 |  |  |  |  |  |
| kernel | `_munlock` | 13 |  |  |  |  |  |
| kernel | `_munmap` | 168 |  |  |  | x | x |
| kernel | `_necp_client_action` | 1 |  |  |  |  |  |
| kernel | `_necp_session_action` | 1 |  |  |  |  |  |
| kernel | `_necp_session_open` | 1 |  |  |  |  |  |
| kernel | `_open` | 248 | x | x | x | x | x |
| kernel | `_open$NOCANCEL` | 4 | x |  |  | x | x |
| kernel | `_open_dprotected_np` | 28 |  |  |  |  |  |
| kernel | `_openat` | 24 | x |  |  | x | x |
| kernel | `_openat$NOCANCEL` | 2 |  |  |  |  |  |
| kernel | `_openat_authenticated_np` | 12 |  |  |  |  |  |
| kernel | `_openbyid_np` | 1 |  |  |  |  |  |
| kernel | `_os_channel_advance_slot` | 2 |  |  |  |  |  |
| kernel | `_os_channel_attr_create` | 2 |  |  |  |  |  |
| kernel | `_os_channel_attr_destroy` | 2 |  |  |  |  |  |
| kernel | `_os_channel_attr_get` | 1 |  |  |  |  |  |
| kernel | `_os_channel_attr_set` | 1 |  |  |  |  |  |
| kernel | `_os_channel_create_extended` | 1 |  |  |  |  |  |
| kernel | `_os_channel_get_fd` | 2 |  |  |  |  |  |
| kernel | `_os_channel_get_next_slot` | 2 |  |  |  |  |  |
| kernel | `_os_channel_read_attr` | 1 |  |  |  |  |  |
| kernel | `_os_channel_ring_id` | 2 |  |  |  |  |  |
| kernel | `_os_channel_rx_ring` | 2 |  |  |  |  |  |
| kernel | `_os_channel_set_slot_properties` | 2 |  |  |  |  |  |
| kernel | `_os_channel_sync` | 2 |  |  |  |  |  |
| kernel | `_os_channel_tx_ring` | 2 |  |  |  |  |  |
| kernel | `_os_fault_with_payload` | 8 |  |  |  |  |  |
| kernel | `_os_proc_available_memory` | 7 |  |  |  |  |  |
| kernel | `_pathconf` | 5 |  |  |  |  |  |
| kernel | `_pid_for_task` | 5 |  |  |  |  |  |
| kernel | `_pipe` | 20 |  |  |  |  |  |
| kernel | `_poll` | 3 |  |  |  |  |  |
| kernel | `_posix_madvise` | 5 | x |  |  | x | x |
| kernel | `_posix_spawn` | 12 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_addchdir` | 1 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_addchdir_np` | 1 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_addclose` | 3 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_adddup2` | 8 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_addfchdir` | 1 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_addfchdir_np` | 1 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_addopen` | 5 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_destroy` | 9 |  |  |  |  |  |
| kernel | `_posix_spawn_file_actions_init` | 10 |  |  |  |  |  |
| kernel | `_posix_spawnattr_destroy` | 4 |  |  |  |  |  |
| kernel | `_posix_spawnattr_init` | 5 |  |  |  |  |  |
| kernel | `_posix_spawnattr_set_use_sanitizers_np` | 1 |  |  |  |  |  |
| kernel | `_posix_spawnattr_set_use_sec_transition_shims_np` | 1 |  |  |  |  |  |
| kernel | `_posix_spawnattr_setarchpref_np` | 1 |  |  |  |  |  |
| kernel | `_posix_spawnattr_setbinpref_np` | 2 |  |  |  |  |  |
| kernel | `_posix_spawnattr_setexceptionports_np` | 1 |  |  |  |  |  |
| kernel | `_posix_spawnattr_setflags` | 5 |  |  |  |  |  |
| kernel | `_posix_spawnattr_setsigdefault` | 1 |  |  |  |  |  |
| kernel | `_posix_spawnattr_setsigmask` | 1 |  |  |  |  |  |
| kernel | `_pread` | 48 | x | x | x | x | x |
| kernel | `_pread$NOCANCEL` | 2 |  |  |  |  |  |
| kernel | `_proc_disable_cpumon` | 1 |  |  |  |  |  |
| kernel | `_proc_disable_wakemon` | 4 |  |  |  |  |  |
| kernel | `_proc_get_cpumon_params` | 1 |  |  |  |  |  |
| kernel | `_proc_get_dirty` | 1 |  |  |  |  |  |
| kernel | `_proc_list_uptrs` | 1 |  |  |  |  |  |
| kernel | `_proc_listallpids` | 4 |  |  |  |  |  |
| kernel | `_proc_listpids` | 1 |  |  |  |  |  |
| kernel | `_proc_listpidspath` | 1 |  |  |  |  |  |
| kernel | `_proc_name` | 50 | x |  |  | x | x |
| kernel | `_proc_pid_rusage` | 18 |  |  |  |  |  |
| kernel | `_proc_pidfdinfo` | 2 |  |  |  |  |  |
| kernel | `_proc_pidinfo` | 32 | x | x | x | x | x |
| kernel | `_proc_pidpath` | 43 | x |  |  | x | x |
| kernel | `_proc_pidpath_audittoken` | 12 |  |  |  | x | x |
| kernel | `_proc_regionfilename` | 2 |  |  |  |  |  |
| kernel | `_proc_reset_footprint_interval` | 3 |  |  |  |  |  |
| kernel | `_proc_set_cpumon_defaults` | 5 |  |  |  |  |  |
| kernel | `_proc_set_cpumon_params` | 4 |  |  |  |  |  |
| kernel | `_proc_set_dirty` | 1 |  |  |  |  |  |
| kernel | `_proc_set_wakemon_defaults` | 1 |  |  |  |  |  |
| kernel | `_proc_setthread_cpupercent` | 1 |  |  |  |  |  |
| kernel | `_proc_track_dirty` | 1 |  |  |  |  |  |
| kernel | `_pselect` | 1 |  |  |  |  |  |
| kernel | `_pselect$DARWIN_EXTSN` | 1 |  |  |  |  |  |
| kernel | `_pthread_getugid_np` | 4 | x | x | x | x | x |
| kernel | `_pthread_setugid_np` | 3 |  |  |  |  |  |
| kernel | `_pwrite` | 33 |  |  |  |  |  |
| kernel | `_pwrite$NOCANCEL` | 2 |  |  |  |  |  |
| kernel | `_pwritev` | 1 |  |  |  |  |  |
| kernel | `_quotactl` | 2 |  |  |  |  |  |
| kernel | `_read` | 125 | x | x | x | x | x |
| kernel | `_read$NOCANCEL` | 4 | x |  |  | x | x |
| kernel | `_readlink` | 31 | x |  |  |  |  |
| kernel | `_readlinkat` | 3 |  |  |  |  |  |
| kernel | `_reboot_np` | 2 |  |  |  |  |  |
| kernel | `_recvfrom` | 7 |  |  |  |  |  |
| kernel | `_recvfrom$NOCANCEL` | 1 |  |  |  |  |  |
| kernel | `_recvmsg` | 10 |  |  |  |  |  |
| kernel | `_recvmsg_x` | 1 |  |  |  |  |  |
| kernel | `_removexattr` | 24 |  |  |  |  |  |
| kernel | `_rename` | 81 |  |  |  |  |  |
| kernel | `_renameat` | 6 |  |  |  |  | x |
| kernel | `_renameatx_np` | 8 |  |  |  |  |  |
| kernel | `_renamex_np` | 12 |  |  |  |  |  |
| kernel | `_rmdir` | 40 |  |  |  |  | x |
| kernel | `_searchfs` | 1 |  |  |  |  |  |
| kernel | `_select` | 11 |  |  |  |  |  |
| kernel | `_select$DARWIN_EXTSN` | 2 |  |  |  |  |  |
| kernel | `_select$NOCANCEL` | 3 |  |  |  |  |  |
| kernel | `_sem_close` | 3 |  |  |  |  |  |
| kernel | `_sem_destroy` | 1 |  |  |  |  |  |
| kernel | `_sem_init` | 1 |  |  |  |  |  |
| kernel | `_sem_open` | 5 |  |  |  |  |  |
| kernel | `_sem_post` | 2 |  |  |  |  |  |
| kernel | `_sem_trywait` | 1 |  |  |  |  |  |
| kernel | `_sem_unlink` | 1 |  |  |  |  |  |
| kernel | `_sem_wait` | 1 |  |  |  |  |  |
| kernel | `_semaphore_create` | 11 | x | x | x | x | x |
| kernel | `_semaphore_destroy` | 10 | x | x | x |  |  |
| kernel | `_semaphore_signal` | 10 | x | x | x |  |  |
| kernel | `_semaphore_signal_all` | 3 |  |  |  |  |  |
| kernel | `_semaphore_timedwait` | 7 |  | x | x |  |  |
| kernel | `_semaphore_timedwait_signal` | 1 |  |  |  |  |  |
| kernel | `_semaphore_wait` | 8 | x | x | x |  |  |
| kernel | `_semaphore_wait_signal` | 1 |  |  |  |  |  |
| kernel | `_sendmsg` | 9 |  |  |  |  |  |
| kernel | `_sendmsg$NOCANCEL` | 1 |  |  |  |  |  |
| kernel | `_sendto` | 11 |  |  |  |  |  |
| kernel | `_sendto$NOCANCEL` | 1 |  |  |  |  |  |
| kernel | `_setattrlist` | 10 |  |  |  |  |  |
| kernel | `_setattrlistat` | 1 |  |  |  |  |  |
| kernel | `_seteuid` | 2 |  |  |  |  |  |
| kernel | `_setgid` | 2 |  |  |  |  |  |
| kernel | `_setiopolicy_np` | 10 |  |  |  |  |  |
| kernel | `_setitimer` | 1 |  |  |  |  |  |
| kernel | `_setpgid` | 1 |  |  |  |  |  |
| kernel | `_setpriority` | 5 |  |  |  |  |  |
| kernel | `_setregid` | 1 |  |  |  |  |  |
| kernel | `_setreuid` | 1 |  |  |  |  |  |
| kernel | `_setrlimit` | 11 |  |  |  |  |  |
| kernel | `_setsid` | 3 |  |  |  |  |  |
| kernel | `_setsockopt` | 32 |  | x |  |  |  |
| kernel | `_setuid` | 6 |  |  |  |  |  |
| kernel | `_setxattr` | 61 |  |  |  |  |  |
| kernel | `_shm_open` | 9 |  |  |  |  |  |
| kernel | `_shm_unlink` | 6 |  |  |  |  |  |
| kernel | `_shmdt` | 1 |  |  |  |  |  |
| kernel | `_shutdown` | 8 |  |  |  |  |  |
| kernel | `_sigpending` | 1 |  |  |  |  |  |
| kernel | `_sigprocmask` | 7 |  |  |  |  |  |
| kernel | `_sigsuspend` | 1 |  |  |  |  |  |
| kernel | `_sigsuspend$NOCANCEL` | 2 |  |  |  |  |  |
| kernel | `_socket` | 39 | x | x | x | x | x |
| kernel | `_socketpair` | 6 |  | x |  |  |  |
| kernel | `_stat` | 164 | x |  |  | x | x |
| kernel | `_statfs` | 54 |  |  |  | x | x |
| kernel | `_statfs_ext` | 1 |  |  |  |  |  |
| kernel | `_symlink` | 21 |  |  |  |  |  |
| kernel | `_symlinkat` | 3 |  |  |  |  |  |
| kernel | `_sync` | 3 |  |  |  |  |  |
| kernel | `_task_create_identity_token` | 7 |  |  |  |  |  |
| kernel | `_task_dyld_process_info_notify_deregister` | 1 |  |  |  |  |  |
| kernel | `_task_dyld_process_info_notify_register` | 1 |  |  |  |  |  |
| kernel | `_task_for_pid` | 2 |  |  |  |  |  |
| kernel | `_task_generate_corpse` | 2 |  |  |  |  |  |
| kernel | `_task_get_exception_ports` | 1 |  |  |  |  |  |
| kernel | `_task_get_special_port` | 13 | x | x | x | x | x |
| kernel | `_task_identity_token_get_task_port` | 1 |  |  |  |  |  |
| kernel | `_task_info` | 81 | x |  |  | x | x |
| kernel | `_task_map_corpse_info_64` | 1 |  |  |  |  |  |
| kernel | `_task_name_for_pid` | 9 |  |  |  | x | x |
| kernel | `_task_read_for_pid` | 3 |  |  |  |  |  |
| kernel | `_task_resume` | 1 |  |  |  |  |  |
| kernel | `_task_resume2` | 4 |  |  |  |  |  |
| kernel | `_task_set_exception_ports` | 1 |  |  |  |  |  |
| kernel | `_task_set_special_port` | 2 | x | x | x | x | x |
| kernel | `_task_suspend2` | 4 |  |  |  |  |  |
| kernel | `_task_threads` | 7 |  |  |  | x | x |
| kernel | `_terminate_with_reason` | 3 |  |  |  |  |  |
| kernel | `_thread_destruct_special_reply_port` | 1 |  |  |  |  | x |
| kernel | `_thread_get_exception_ports` | 1 |  |  |  |  |  |
| kernel | `_thread_get_special_reply_port` | 2 | x |  |  | x | x |
| kernel | `_thread_get_state` | 6 |  |  |  | x | x |
| kernel | `_thread_info` | 21 |  |  |  |  |  |
| kernel | `_thread_policy_get` | 4 |  |  |  |  |  |
| kernel | `_thread_policy_set` | 17 |  |  |  |  |  |
| kernel | `_thread_resume` | 3 |  |  |  |  |  |
| kernel | `_thread_selfcounts` | 5 |  |  |  | x | x |
| kernel | `_thread_set_exception_ports` | 3 |  |  |  |  |  |
| kernel | `_thread_set_state` | 1 |  |  |  |  |  |
| kernel | `_thread_suspend` | 3 |  |  |  |  |  |
| kernel | `_thread_switch` | 4 |  |  |  |  |  |
| kernel | `_truncate` | 8 |  |  |  |  |  |
| kernel | `_umask` | 8 |  |  |  |  |  |
| kernel | `_unlink` | 115 |  |  |  |  |  |
| kernel | `_unlinkat` | 17 |  |  |  |  | x |
| kernel | `_utimensat` | 1 |  |  |  |  |  |
| kernel | `_utimes` | 11 |  |  |  |  |  |
| kernel | `_vm_allocate` | 42 | x | x | x | x | x |
| kernel | `_vm_behavior_set` | 1 |  |  |  |  |  |
| kernel | `_vm_copy` | 13 |  |  |  |  | x |
| kernel | `_vm_deallocate` | 57 | x | x | x | x | x |
| kernel | `_vm_kernel_page_mask` | 4 |  |  |  |  |  |
| kernel | `_vm_kernel_page_shift` | 1 |  |  |  |  |  |
| kernel | `_vm_kernel_page_size` | 7 |  |  |  |  |  |
| kernel | `_vm_map` | 3 |  |  |  |  |  |
| kernel | `_vm_map_page_query` | 1 |  |  |  |  |  |
| kernel | `_vm_page_mask` | 22 |  |  |  |  |  |
| kernel | `_vm_page_shift` | 5 |  |  |  |  |  |
| kernel | `_vm_page_size` | 81 |  |  |  |  |  |
| kernel | `_vm_protect` | 5 |  |  |  |  | x |
| kernel | `_vm_purgable_control` | 11 |  |  |  |  | x |
| kernel | `_vm_read` | 2 |  |  |  |  |  |
| kernel | `_vm_read_overwrite` | 1 |  |  |  |  |  |
| kernel | `_vm_region_64` | 3 |  |  |  |  |  |
| kernel | `_vm_region_recurse_64` | 1 |  |  |  |  |  |
| kernel | `_vm_remap` | 4 |  |  |  | x | x |
| kernel | `_voucher_mach_msg_adopt` | 2 |  | x |  | x | x |
| kernel | `_voucher_mach_msg_clear` | 4 |  |  |  |  |  |
| kernel | `_voucher_mach_msg_revert` | 2 |  | x |  | x | x |
| kernel | `_voucher_mach_msg_set` | 27 | x |  |  | x | x |
| kernel | `_wait4` | 3 |  |  |  |  |  |
| kernel | `_work_interval_copy_port` | 1 |  |  |  |  |  |
| kernel | `_work_interval_create` | 2 |  |  |  |  |  |
| kernel | `_work_interval_destroy` | 1 |  |  |  |  |  |
| kernel | `_work_interval_instance_alloc` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_clear` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_finish` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_free` | 1 |  |  |  |  |  |
| kernel | `_work_interval_instance_set_complexity` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_set_deadline` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_set_finish` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_set_start` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_start` | 2 |  |  |  |  |  |
| kernel | `_work_interval_instance_update` | 2 |  |  |  |  |  |
| kernel | `_work_interval_join` | 1 |  |  |  |  |  |
| kernel | `_work_interval_join_port` | 1 |  |  |  |  |  |
| kernel | `_work_interval_leave` | 1 |  |  |  |  |  |
| kernel | `_write` | 125 |  | x | x |  | x |
| kernel | `_write$NOCANCEL` | 5 | x | x | x | x | x |
| kernel | `_writev` | 16 |  |  |  |  | x |
| kernel | `_writev$NOCANCEL` | 3 |  |  |  |  |  |
| platform | `_OSAtomicAdd32` | 0 |  |  | x |  |  |
| platform | `_OSAtomicAdd64` | 2 |  |  | x | x | x |
| platform | `_OSAtomicAnd32` | 0 |  |  | x |  |  |
| platform | `_OSAtomicCompareAndSwap32` | 0 |  |  | x |  |  |
| platform | `_OSAtomicCompareAndSwapLong` | 1 |  |  |  |  |  |
| platform | `_OSAtomicDecrement32` | 0 |  |  | x |  |  |
| platform | `_OSAtomicDecrement32Barrier` | 1 |  |  |  | x | x |
| platform | `_OSAtomicDequeue` | 9 | x |  | x | x | x |
| platform | `_OSAtomicEnqueue` | 9 | x |  | x | x | x |
| platform | `_OSAtomicIncrement32` | 1 |  |  | x |  |  |
| platform | `_OSAtomicIncrement32Barrier` | 1 | x | x | x | x | x |
| platform | `_OSAtomicIncrement64` | 1 |  |  |  |  |  |
| platform | `_OSAtomicOr32` | 0 |  |  | x |  |  |
| platform | `_OSAtomicOr32Orig` | 0 |  |  | x |  |  |
| platform | `_OSAtomicTestAndClear` | 0 |  |  | x |  |  |
| platform | `_OSAtomicTestAndSet` | 0 |  |  | x |  |  |
| platform | `_OSAtomicXor32` | 0 |  |  | x |  |  |
| platform | `_OSMemoryBarrier` | 1 |  |  |  |  |  |
| platform | `_OSSpinLockLock` | 1 |  |  |  |  |  |
| platform | `_OSSpinLockTry` | 0 |  |  | x |  |  |
| platform | `_OSSpinLockUnlock` | 1 |  |  | x |  |  |
| platform | `___libplatform_init` | 1 | x | x | x | x | x |
| platform | `___platform_sigaction` | 1 |  |  |  |  |  |
| platform | `__longjmp` | 1 |  |  |  |  |  |
| platform | `__os_alloc_once` | 6 | x | x | x | x | x |
| platform | `__os_nospin_lock_lock` | 7 |  |  |  |  |  |
| platform | `__os_nospin_lock_trylock` | 1 |  |  |  |  |  |
| platform | `__os_nospin_lock_unlock` | 8 |  |  |  |  |  |
| platform | `__os_once` | 8 | x | x | x | x | x |
| platform | `__platform_bzero` | 3 |  |  |  |  |  |
| platform | `__platform_memccpy` | 1 |  |  |  |  |  |
| platform | `__platform_memchr` | 1 | x | x | x | x | x |
| platform | `__platform_memcmp` | 2 | x | x | x | x | x |
| platform | `__platform_memcmp_zero_aligned8` | 1 |  |  |  |  |  |
| platform | `__platform_memmove` | 5 |  |  |  |  |  |
| platform | `__platform_memset` | 2 |  |  |  |  |  |
| platform | `__platform_memset_pattern16` | 1 |  |  |  |  |  |
| platform | `__platform_memset_pattern4` | 1 |  |  | x | x | x |
| platform | `__platform_memset_pattern8` | 1 |  |  |  |  |  |
| platform | `__platform_strchr` | 4 | x | x | x | x | x |
| platform | `__platform_strcmp` | 4 | x | x | x | x | x |
| platform | `__platform_strcpy` | 2 | x |  |  | x | x |
| platform | `__platform_strlcat` | 2 |  |  |  | x | x |
| platform | `__platform_strlcpy` | 4 | x | x | x | x | x |
| platform | `__platform_strlen` | 4 | x | x | x | x | x |
| platform | `__platform_strncmp` | 4 | x | x | x | x | x |
| platform | `__platform_strncpy` | 1 | x |  |  | x | x |
| platform | `__platform_strnlen` | 1 | x | x | x | x | x |
| platform | `__platform_strstr` | 2 | x | x | x | x | x |
| platform | `__setjmp` | 2 |  |  |  |  |  |
| platform | `__simple_asl_log` | 1 |  |  |  |  |  |
| platform | `__simple_asl_log_prog` | 1 |  |  |  |  |  |
| platform | `__simple_asl_msg_new` | 1 |  |  |  |  |  |
| platform | `__simple_asl_msg_set` | 1 |  |  |  |  |  |
| platform | `__simple_asl_send` | 1 |  |  |  |  |  |
| platform | `__simple_dprintf` | 1 |  |  |  |  |  |
| platform | `__simple_esappend` | 1 |  |  |  |  |  |
| platform | `__simple_esprintf` | 1 |  |  |  |  |  |
| platform | `__simple_getenv` | 2 |  |  |  |  |  |
| platform | `__simple_put` | 1 |  |  |  |  |  |
| platform | `__simple_putline` | 1 |  |  |  |  |  |
| platform | `__simple_salloc` | 1 |  |  |  |  |  |
| platform | `__simple_sappend` | 1 |  |  |  |  |  |
| platform | `__simple_sfree` | 1 |  |  |  |  |  |
| platform | `__simple_sprintf` | 1 |  |  |  |  |  |
| platform | `__simple_sresize` | 1 |  |  |  |  |  |
| platform | `__simple_string` | 1 |  |  |  |  |  |
| platform | `__simple_vdprintf` | 1 |  |  |  |  |  |
| platform | `__simple_vesprintf` | 1 |  |  |  |  |  |
| platform | `__simple_vsprintf` | 1 |  |  |  |  |  |
| platform | `_bcmp` | 5 |  |  |  |  |  |
| platform | `_bzero` | 1115 |  |  |  |  |  |
| platform | `_fls` | 2 |  |  | x |  |  |
| platform | `_flsl` | 9 | x | x |  | x | x |
| platform | `_flsll` | 3 |  |  | x | x | x |
| platform | `_index` | 15 |  |  |  |  |  |
| platform | `_longjmp` | 10 |  |  |  |  |  |
| platform | `_memccpy` | 2 |  |  |  |  |  |
| platform | `_memchr` | 192 | x | x | x | x | x |
| platform | `_memcmp` | 456 | x | x | x | x | x |
| platform | `_memcpy` | 1188 |  |  |  |  |  |
| platform | `_memmove` | 1112 |  |  |  |  |  |
| platform | `_memset` | 318 |  |  |  |  |  |
| platform | `_memset_pattern16` | 96 |  |  |  |  |  |
| platform | `_memset_pattern4` | 29 |  |  | x | x | x |
| platform | `_memset_pattern8` | 18 |  |  |  |  |  |
| platform | `_os_script_config_storage` | 1 |  |  |  |  |  |
| platform | `_os_security_config_get` | 1 |  |  |  |  |  |
| platform | `_os_security_config_get_for_proc` | 1 |  |  |  |  |  |
| platform | `_os_security_config_get_for_task` | 1 |  |  |  |  |  |
| platform | `_os_sync_wait_on_address` | 1 |  |  |  |  |  |
| platform | `_os_sync_wait_on_address_with_deadline` | 1 |  |  |  |  |  |
| platform | `_os_sync_wait_on_address_with_timeout` | 1 |  |  |  |  |  |
| platform | `_os_sync_wake_by_address_all` | 1 |  |  |  |  |  |
| platform | `_os_sync_wake_by_address_any` | 1 |  |  |  |  |  |
| platform | `_os_unfair_lock_assert_not_owner` | 53 | x |  |  | x | x |
| platform | `_os_unfair_lock_assert_owner` | 140 | x | x | x | x | x |
| platform | `_os_unfair_lock_lock` | 766 | x | x | x | x | x |
| platform | `_os_unfair_lock_lock_with_flags` | 1 |  |  |  |  |  |
| platform | `_os_unfair_lock_lock_with_options` | 53 | x | x | x | x | x |
| platform | `_os_unfair_lock_trylock` | 54 | x | x | x | x | x |
| platform | `_os_unfair_lock_unlock` | 782 | x | x | x | x | x |
| platform | `_os_unfair_recursive_lock_lock_with_options` | 65 | x | x | x | x | x |
| platform | `_os_unfair_recursive_lock_trylock` | 10 |  |  |  | x | x |
| platform | `_os_unfair_recursive_lock_tryunlock4objc` | 1 | x | x | x | x | x |
| platform | `_os_unfair_recursive_lock_unlock` | 65 | x | x | x | x | x |
| platform | `_os_unfair_recursive_lock_unlock_forked_child` | 1 |  |  |  |  |  |
| platform | `_setjmp` | 10 |  |  |  |  |  |
| platform | `_siglongjmp` | 2 |  |  |  |  |  |
| platform | `_sigsetjmp` | 2 |  |  |  |  |  |
| platform | `_strchr` | 110 | x | x | x | x | x |
| platform | `_strcmp` | 339 | x | x | x | x | x |
| platform | `_strcpy` | 169 | x |  |  | x | x |
| platform | `_strlcat` | 42 |  |  |  | x | x |
| platform | `_strlcpy` | 104 | x | x | x | x | x |
| platform | `_strlen` | 609 | x | x | x | x | x |
| platform | `_strncmp` | 185 | x | x | x | x | x |
| platform | `_strncpy` | 102 | x |  |  | x | x |
| platform | `_strnlen` | 85 | x | x | x | x | x |
| platform | `_strstr` | 87 | x | x | x | x | x |
| platform | `_sys_dcache_flush` | 1 |  |  |  |  |  |
| platform | `_sys_icache_invalidate` | 2 |  |  |  |  |  |
| pthread | `____chkstk_darwin` | 1 |  |  |  |  |  |
| pthread | `___pthread_init` | 1 | x | x | x | x | x |
| pthread | `___pthread_late_init` | 1 | x | x | x | x | x |
| pthread | `___pthread_workqueue_setkill` | 1 |  |  |  |  |  |
| pthread | `___unix_conforming` | 1 |  |  |  |  |  |
| pthread | `__pthread_atfork_child` | 1 |  |  |  |  |  |
| pthread | `__pthread_atfork_child_handlers` | 1 |  |  |  |  |  |
| pthread | `__pthread_atfork_parent` | 1 |  |  |  |  |  |
| pthread | `__pthread_atfork_parent_handlers` | 1 |  |  |  |  |  |
| pthread | `__pthread_atfork_prepare` | 1 |  |  |  |  |  |
| pthread | `__pthread_atfork_prepare_handlers` | 1 |  |  |  |  |  |
| pthread | `__pthread_clear_qos_tsd` | 1 |  |  |  |  |  |
| pthread | `__pthread_exit_if_canceled` | 1 |  |  |  |  |  |
| pthread | `__pthread_qos_class_decode` | 1 | x | x | x | x | x |
| pthread | `__pthread_qos_class_encode` | 1 | x | x | x | x | x |
| pthread | `__pthread_qos_override_end_direct` | 1 |  | x |  | x | x |
| pthread | `__pthread_qos_override_start_direct` | 1 |  |  |  |  |  |
| pthread | `__pthread_set_properties_self` | 1 |  | x |  | x | x |
| pthread | `__pthread_setspecific_static` | 11 | x | x | x | x | x |
| pthread | `__pthread_workloop_create` | 1 |  |  |  |  |  |
| pthread | `__pthread_workloop_destroy` | 1 |  |  |  |  |  |
| pthread | `__pthread_workqueue_add_cooperativethreads` | 1 |  |  |  |  |  |
| pthread | `__pthread_workqueue_addthreads` | 1 | x | x | x | x | x |
| pthread | `__pthread_workqueue_allow_send_signals` | 1 |  |  |  |  |  |
| pthread | `__pthread_workqueue_override_reset` | 1 |  |  |  |  |  |
| pthread | `__pthread_workqueue_override_start_direct` | 1 |  |  |  |  | x |
| pthread | `__pthread_workqueue_override_start_direct_check_owner` | 1 |  |  |  |  |  |
| pthread | `__pthread_workqueue_set_event_manager_priority` | 1 | x | x |  | x | x |
| pthread | `__pthread_workqueue_supported` | 1 | x | x | x | x | x |
| pthread | `_posix_spawnattr_set_qos_class_np` | 1 |  |  |  |  |  |
| pthread | `_pthread_atfork` | 9 | x | x | x | x | x |
| pthread | `_pthread_attr_destroy` | 35 |  | x |  | x | x |
| pthread | `_pthread_attr_get_qos_class_np` | 1 |  |  | x |  |  |
| pthread | `_pthread_attr_getdetachstate` | 0 |  |  | x |  |  |
| pthread | `_pthread_attr_getguardsize` | 0 |  |  | x |  |  |
| pthread | `_pthread_attr_getinheritsched` | 0 |  |  | x |  |  |
| pthread | `_pthread_attr_getschedparam` | 15 | x | x | x | x | x |
| pthread | `_pthread_attr_getschedpolicy` | 1 | x | x |  | x | x |
| pthread | `_pthread_attr_getscope` | 0 |  |  | x |  |  |
| pthread | `_pthread_attr_getstacksize` | 4 |  |  | x |  |  |
| pthread | `_pthread_attr_init` | 41 | x | x | x | x | x |
| pthread | `_pthread_attr_set_qos_class_np` | 11 |  |  | x |  | x |
| pthread | `_pthread_attr_setcpupercent_np` | 1 |  |  |  |  |  |
| pthread | `_pthread_attr_setdetachstate` | 23 | x | x | x | x | x |
| pthread | `_pthread_attr_setinheritsched` | 2 |  |  |  |  |  |
| pthread | `_pthread_attr_setschedparam` | 19 |  |  |  |  |  |
| pthread | `_pthread_attr_setschedpolicy` | 17 |  |  |  |  |  |
| pthread | `_pthread_attr_setscope` | 6 | x | x | x | x | x |
| pthread | `_pthread_attr_setstack` | 1 |  |  |  |  |  |
| pthread | `_pthread_attr_setstacksize` | 14 |  |  | x |  |  |
| pthread | `_pthread_attr_setworkinterval_np` | 1 |  |  |  |  |  |
| pthread | `_pthread_cond_broadcast` | 40 | x | x | x | x | x |
| pthread | `_pthread_cond_destroy` | 47 | x | x |  |  | x |
| pthread | `_pthread_cond_init` | 50 | x | x |  | x | x |
| pthread | `_pthread_cond_signal` | 43 |  | x | x |  |  |
| pthread | `_pthread_cond_signal_thread_np` | 1 |  |  |  |  |  |
| pthread | `_pthread_cond_timedwait` | 13 |  |  | x |  |  |
| pthread | `_pthread_cond_timedwait_relative_np` | 13 |  |  | x |  |  |
| pthread | `_pthread_cond_wait` | 55 | x | x |  |  | x |
| pthread | `_pthread_condattr_destroy` | 1 |  |  |  |  |  |
| pthread | `_pthread_condattr_init` | 1 |  |  |  |  |  |
| pthread | `_pthread_cpu_number_np` | 2 | x | x | x | x | x |
| pthread | `_pthread_create` | 68 |  | x | x | x | x |
| pthread | `_pthread_current_stack_contains_np` | 1 |  |  |  |  |  |
| pthread | `_pthread_dependency_fulfill_np` | 4 |  |  |  |  |  |
| pthread | `_pthread_dependency_init_np` | 4 |  |  |  |  |  |
| pthread | `_pthread_dependency_wait_np` | 4 |  |  |  |  |  |
| pthread | `_pthread_detach` | 9 |  |  |  | x | x |
| pthread | `_pthread_equal` | 18 | x | x | x | x | x |
| pthread | `_pthread_exit` | 8 |  | x | x | x | x |
| pthread | `_pthread_fchdir_np` | 7 |  |  |  |  |  |
| pthread | `_pthread_from_mach_thread_np` | 1 |  |  |  |  |  |
| pthread | `_pthread_get_qos_class_np` | 12 |  | x |  |  |  |
| pthread | `_pthread_get_stackaddr_np` | 10 | x |  |  | x | x |
| pthread | `_pthread_get_stacksize_np` | 9 | x |  | x | x | x |
| pthread | `_pthread_getname_np` | 12 |  | x | x |  |  |
| pthread | `_pthread_getschedparam` | 16 |  |  | x |  |  |
| pthread | `_pthread_getspecific` | 107 | x | x | x | x | x |
| pthread | `_pthread_install_workgroup_functions_np` | 1 | x | x | x | x | x |
| pthread | `_pthread_introspection_hook_install` | 1 |  |  |  |  |  |
| pthread | `_pthread_is_threaded_np` | 4 |  |  |  |  |  |
| pthread | `_pthread_join` | 32 |  |  | x |  |  |
| pthread | `_pthread_key_create` | 97 | x | x | x | x | x |
| pthread | `_pthread_key_delete` | 6 |  |  | x |  |  |
| pthread | `_pthread_key_init_np` | 12 | x | x | x | x | x |
| pthread | `_pthread_kill` | 7 |  |  |  |  |  |
| pthread | `_pthread_mach_thread_np` | 36 | x | x | x | x | x |
| pthread | `_pthread_main_np` | 54 | x | x | x | x | x |
| pthread | `_pthread_main_thread_np` | 5 | x | x | x | x | x |
| pthread | `_pthread_mutex_destroy` | 114 | x | x | x | x | x |
| pthread | `_pthread_mutex_init` | 135 | x | x | x | x | x |
| pthread | `_pthread_mutex_lock` | 201 | x | x | x | x | x |
| pthread | `_pthread_mutex_trylock` | 22 | x | x | x |  | x |
| pthread | `_pthread_mutex_unlock` | 200 | x | x | x | x | x |
| pthread | `_pthread_mutexattr_destroy` | 35 |  | x |  | x | x |
| pthread | `_pthread_mutexattr_gettype` | 0 |  |  | x |  |  |
| pthread | `_pthread_mutexattr_init` | 45 | x | x | x | x | x |
| pthread | `_pthread_mutexattr_setpolicy_np` | 3 |  |  |  |  |  |
| pthread | `_pthread_mutexattr_setprotocol` | 1 |  |  |  |  |  |
| pthread | `_pthread_mutexattr_setpshared` | 2 |  |  |  |  |  |
| pthread | `_pthread_mutexattr_settype` | 42 | x | x | x | x | x |
| pthread | `_pthread_once` | 69 | x | x | x | x | x |
| pthread | `_pthread_override_qos_class_end_np` | 5 |  |  |  |  |  |
| pthread | `_pthread_override_qos_class_start_np` | 5 |  |  |  |  |  |
| pthread | `_pthread_qos_max_parallelism` | 5 |  |  |  |  | x |
| pthread | `_pthread_rwlock_destroy` | 35 |  |  |  |  |  |
| pthread | `_pthread_rwlock_init` | 39 |  |  |  | x | x |
| pthread | `_pthread_rwlock_rdlock` | 45 | x |  | x | x | x |
| pthread | `_pthread_rwlock_tryrdlock` | 4 |  |  | x |  |  |
| pthread | `_pthread_rwlock_trywrlock` | 4 |  |  | x |  |  |
| pthread | `_pthread_rwlock_unlock` | 47 | x |  | x | x | x |
| pthread | `_pthread_rwlock_wrlock` | 46 | x |  | x | x | x |
| pthread | `_pthread_rwlockattr_destroy` | 2 |  |  |  |  |  |
| pthread | `_pthread_rwlockattr_init` | 2 |  |  |  |  |  |
| pthread | `_pthread_self` | 129 | x | x | x | x | x |
| pthread | `_pthread_self_is_exiting_np` | 2 |  |  |  |  |  |
| pthread | `_pthread_set_fixedpriority_self` | 5 |  |  |  |  |  |
| pthread | `_pthread_set_qos_class_self_np` | 9 |  |  |  |  |  |
| pthread | `_pthread_setcancelstate` | 1 |  |  |  |  |  |
| pthread | `_pthread_setcanceltype` | 2 |  |  |  |  |  |
| pthread | `_pthread_setname_np` | 37 |  | x | x |  | x |
| pthread | `_pthread_setschedparam` | 18 |  |  |  |  |  |
| pthread | `_pthread_setspecific` | 112 | x | x | x | x | x |
| pthread | `_pthread_sigmask` | 6 |  |  |  |  |  |
| pthread | `_pthread_stack_frame_decode_np` | 1 | x |  |  | x | x |
| pthread | `_pthread_testcancel` | 2 |  |  | x | x | x |
| pthread | `_pthread_threadid_np` | 23 |  |  | x |  | x |
| pthread | `_pthread_time_constraint_max_parallelism` | 1 |  |  |  |  |  |
| pthread | `_pthread_workqueue_setup` | 1 | x | x | x | x | x |
| pthread | `_pthread_yield_np` | 5 |  |  |  |  |  |
| pthread | `_qos_class_main` | 8 | x | x | x | x | x |
| pthread | `_qos_class_self` | 111 |  |  | x | x | x |
| pthread | `_sched_get_priority_max` | 3 |  |  | x |  |  |
| pthread | `_sched_get_priority_min` | 3 |  |  | x |  |  |
| pthread | `_sched_yield` | 26 |  |  |  |  |  |

Totals: kernel 539 bound / 153 called, platform 122 bound / 59 called, pthread 135 bound / 80 called
