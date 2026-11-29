# Real iOS Simulator runtime under Sable

`sable sim` runs unmodified iOS Simulator binaries (arm64 Mach-O, platform
IOSSIMULATOR, built with the `iphonesimulator` SDK) on Linux arm64, natively,
with Apple's own simulator runtime: `dyld_sim`, the simulator dyld shared
cache (libSystem, libdispatch, libobjc, libxpc, CoreFoundation, Foundation,
UIKit, SwiftUI, ...) and the three macOS host libraries a simulator process
loads (`libsystem_kernel`, `libsystem_platform`, `libsystem_pthread`). Sable
plays the two roles the Mac normally plays: the XNU kernel and the macOS host
dyld. Code: `modules/sable/src/darwin/`.

Status (iOS 27.2 runtime 24B8117, Docker linux/arm64 on an Apple-silicon Mac):

- Milestone 1 is done. Two unmodified command-line tools that use the real
  Foundation print exactly what the real Simulator prints
  (`scripts/real-runtime.sh`, `tests/real_runtime.rs`).
- Milestone 2 is in progress. The Xcode-template UIKit app and the SwiftUI
  SandboxDemo get through `UIApplicationMain`'s preparations and wait in
  `GSEventRunModal` for FrontBoard to give them a scene. No frame is rendered
  yet. See "Milestone 2" below.

## Running

```sh
# on the Mac: build fixtures, check them on the real Simulator, run the test in arm64 Docker
scripts/real-runtime.sh                 # --update rewrites fixtures/sim/*.expected from the Simulator
scripts/build-sim-apps.sh OUT_DIR       # UIKitTemplate.app and SandboxDemo.app

# inside linux/arm64 (the runtime root mounted read-only)
SABLE_SIM_HOST_LIBS=/sim/hostlib SABLE_SIM_CACHE=/sim/cache \
  sable sim --root /sim/root /path/to/tool [args]
```

Environment:

| variable | meaning |
|---|---|
| `SABLE_SIM_HOST_LIBS` | directory with the macOS `libsystem_{kernel,platform,pthread}.dylib` (dyld_sim loads them from `/usr/lib/system`; Docker cannot bind those SIP files, so the script copies them next to the build, on the Mac) |
| `SABLE_SIM_CACHE` | writable directory for the TPIDRRO rewrite index (the 2 GB cache text is scanned once, later launches reuse the list) |
| `SABLE_SIM_HOME` | the simulated device's home (`HOME`, `CFFIXED_USER_HOME`, `TMPDIR`); default `/tmp/sable-sim-home` |
| `SIMCTL_CHILD_X=v` | passes `X=v` to the guest, as `simctl spawn` does |
| `SABLE_TRACE=1` | every BSD call, Mach trap, MIG routine, helper call and kevent change, with results |
| `SABLE_BT_CALLS=-18,47` | guest backtrace for these `x16` values |
| `SABLE_WATCHDOG=N` | after N s, every guest thread prints where it is (guest PC, or the call it is blocked in) |
| `SABLE_INVENTORY=f.tsv` | write the call inventory on exit |
| `SABLE_EXIT_AFTER=N` | stop after N s (for apps), status 124 |
| `SABLE_SECCOMP=off` | do not install the trap filter (guest syscalls then reach Linux: debugging only) |

`scripts/sim-symbolize.py ROOT ADDR...` symbolicates simulator shared-cache
addresses from the cache's own symbol tables (`-` rewrites a Sable log,
`--dis ADDR N` disassembles with the dev container's objdump).

Apple's runtime, SDK and every SDK-built binary stay on the Mac. They are
bind-mounted read-only into local Docker and never committed or copied
elsewhere. The repository holds only the fixture sources and the text the
real Simulator printed.

## How it works

### Getting into the kernel

Guest code runs natively on host threads. A Darwin process enters the kernel
only with `svc #0x80`. Linux ignores the immediate and would run whatever
`x8` names, so Sable installs a seccomp filter, before mapping any guest code,
that allows syscalls only from the host's own executable mappings (Sable,
glibc, ld.so, the vDSO) and returns `SECCOMP_RET_TRAP` for everything else.
Each guest `svc` therefore arrives as SIGSYS with the guest registers in the
signal frame, and guest instructions are left untouched. `x16` selects the
call: > 0 BSD syscall, < 0 Mach trap, `0x80000000` machdep (TSD base),
`0x0AB1_0000 + i` Sable's host-dyld helper stubs. Results follow the Darwin
ABI: carry flag and errno for BSD calls, `kern_return_t` in `x0` for traps.

The handler runs on a per-thread alternate signal stack aligned to 1 MiB.
Its first word holds the host thread pointer, so the entry stub switches
`TPIDR_EL0` from the guest TSD to glibc's TLS and back without touching
memory the guest owns. Faults (SIGSEGV/BUS/ILL/TRAP/FPE) print the guest
registers and a frame-pointer backtrace, then exit with 128+signal.

Only two kinds of guest instruction mean something different on Linux, and
both are rewritten in memory when a mapping becomes executable (never on
disk). `mrs Xt, TPIDRRO_EL0` (Darwin TSD base, read-only for Linux user space)
becomes `mrs Xt, TPIDR_EL0`. `mrs Xt, TPIDR_EL0` (Darwin's CPU number) becomes
`movz Xt, #0`. Exclusives, LSE atomics, FP/SIMD and everything else run as is.

### Host dyld

`loader.rs` maps the main executable at its linked address and `dyld_sim` at
a slide, builds the initial stack in dyld's `KernelArgs` layout (header,
argc, argv, envp, apple strings with `main_stack`, `ptr_munge`, `th_port`,
`malloc_entropy`, `stack_guard`), and enters a tiny bootstrap that calls
`_dyld_sim_prepare(argc, argv, envp, apple, mainMH, dyldMH, slide, helpers,
&startGlue)` and then the returned `start_sim`. `helpers` is the version-18
`dyld::SyscallHelpers` table (dyld/dyldSyscallInterface.h); every entry is a
guest stub that traps back into Sable. dyld_sim maps the shared cache itself,
privately, through those helpers. The main thread starts with a TSD 0xe0
bytes into zeroed storage, because `__pthread_init` takes `TPIDRRO_EL0 -
0xe0` as the main thread's `pthread_s`. The guest sees the container's file
system. The runtime root is passed in `DYLD_ROOT_PATH`/`IPHONE_SIMULATOR_ROOT`
as CoreSimulator does, and paths to the three host libraries are redirected
to `SABLE_SIM_HOST_LIBS`.

Address space: the commpage at 0xF_FFFF_C000 and 0xF_FFFF_4000 (time base,
CPU count and capabilities, page shift), the low 4 GiB left unmapped as
`__PAGEZERO`, the shared region (around 0x1_8000_0000–0x2_A800_0000) free for
dyld_sim, and every other guest allocation in an arena from 64 GiB up (below
2^47), with `MAP_FIXED_NOREPLACE` so host mappings are never replaced.

### Mach

There is one task and one IPC space, so port names are global (`mach.rs`).
Ports are receive ports with message queues, port sets, kernel objects (task,
host, threads, semaphores, clocks, mk_timers), and Sable services. Sends to a
receive port queue the message with the header turned around and
descriptors' dispositions converted (MOVE_RECEIVE→PORT_RECEIVE,
MAKE/COPY/MOVE_SEND→PORT_SEND, *_SEND_ONCE→PORT_SEND_ONCE). OOL memory is
copied. Sends to kernel objects run a MIG routine and queue the reply on the
reply port. `mach_msg2` (scalar and vector forms) and the legacy
`mach_msg_trap` share one path. Receives honour timeouts, MACH_RCV_LARGE and
trailer requests (audit tokens carry the real uid/gid/pid). Semaphores,
mk_timers, `mach_vm_*` (allocate, deallocate, protect, map, remap, region,
read), `task_threads` and `thread_get_state` (another thread's PC sampled with
SIGUSR2, for libobjc's cache collector) are implemented.

### Threads, libdispatch and kqueue

`bsdthread_create` and every workqueue thread are real host threads entering
guest code with XNU's register and stack layout. `workq_kernreturn` keeps a
pool: requests wake parked threads or create new ones (up to 64), and
THREAD_RETURN parks a thread inside its own signal handler until there is
work, then re-enters `_pthread_wqthread` with WQ_FLAG_THREAD_REUSE.

libdispatch on this runtime requires the kevent workqueue and workloops, so
`kq.rs` implements both. It handles kevent, kevent64 and kevent_qos for
EVFILT_USER, MACHPORT, TIMER, READ and WRITE (others register but never fire).
Knotes on the workqueue kqueue are delivered to workqueue threads in the
kevent list XNU puts below the `pthread_t`. There is at most one event-manager
thread at a time. `kevent_id` workloops get a servicer thread carrying the
thread request and ready knotes (the workloop id sits before the list). Each
workloop has one servicer at a time and is redriven while its thread request
stays. NOTE_WL_SYNC_WAIT blocks until the matching SYNC_WAKE. Mach ports are
reported as `MACH_RCV_TOO_LARGE` with size and identity, and libdispatch then
receives the message itself. A host service thread watches timers, fds and
queues.

ulock (`os_unfair_lock`, `dispatch_once`) maps onto futexes. psynch mutexes
and condition variables (recursive and error-checking mutexes,
NSCondition/pthread_cond) use per-address wakeup tokens: libpthread rechecks
its sequence words after every return, so a wake is a hint and a token makes a
wake that races ahead of its waiter count.

### launchd and services

The task's bootstrap port is served by `launchd.rs`, which speaks libxpc's
pipe protocol (Mach message id `0x40000000|routine`, body a serialized XPC
dictionary `?cpx` v5). Lookups (routine 207) are recorded for the service
inventory and answered with ESRCH unless Sable provides the service
(`services.rs`). Today Sable provides backboardd's display services
(`_BKSDisplayGetMainScreenInfo`: 1206×2622 px at 3×, from
`SABLE_SCREEN_*`) and an IOKit main port whose requests fail. No cfprefsd
runs: Sable sets `__CFPREFERENCES_AVOID_DAEMON=1`, CoreFoundation's own
daemon-less mode, which runs a "direct" cfprefsd in-process over anonymous
XPC between threads.

## Milestone 1: Foundation tools

Fixtures (`modules/sable/fixtures/sim/`, sources only):

- `foundation_tool.m`: NSString formatting, splitting and Unicode; NSArray
  sort, KVC aggregates, NSPredicate; NSMutableDictionary; NSDateFormatter
  (en_US_POSIX, UTC) and NSISO8601DateFormatter; NSJSONSerialization
  (sorted-keys write, parse back); NSOperationQueue (4 concurrent, 8
  operations, NSLock); dispatch_async + dispatch_semaphore; dispatch groups
  with `@synchronized`; 1000 nested `@autoreleasepool`s.
- `runloop_tool.m`: NSThread with NSCondition, a CFRunLoop timer on the main
  run loop, NSTimer plus `dispatch_after` on the main queue, a thread with its
  own NSRunLoop driven by `performSelector:onThread:waitUntilDone:`,
  `socketpair`, TCP loopback (`bind`/`listen`/`connect`/`accept`/`send`) with
  a `DISPATCH_SOURCE_TYPE_READ` source, and numeric `getaddrinfo`.

Built with `xcrun --sdk iphonesimulator clang -arch arm64
-mios-simulator-version-min=17.0 -fobjc-arc -O1 -framework Foundation`. The
expected output is what `xcrun simctl spawn <booted device>` printed. Under
Sable both match byte for byte (`diff` is empty), in the harness and in 20
back-to-back runs of each tool. Earlier stress runs found three races, all
fixed: psynch mutexes, two concurrent event managers, and the test's own
timer timing.

## Syscall and Mach-trap inventory

What the five programs called (counts per run). Generated with
`scripts/sim-inventory.py` from `SABLE_INVENTORY` files. Programs:
`envdump` (C, libSystem only), the two Foundation tools, and the two apps
(stopped after 20 s waiting for a scene). "stub" means Sable answers with a
fixed result instead of emulating the call. The services rows are bootstrap
lookups.

| kind | number | name | status | envdump | foundation_tool | runloop_tool | UIKitTemplate | SandboxDemo |
|---|---|---|---|---|---|---|---|---|
| bsd | 3 | read | implemented | 1 | 70 | 3 | 192 | 165 |
| bsd | 4 | write | implemented |  |  | 1 |  |  |
| bsd | 5 | open | implemented | 9 | 220 | 33 | 695 | 614 |
| bsd | 6 | sys_close | implemented | 10 | 60 | 18 | 181 | 164 |
| bsd | 20 | getpid | implemented | 2 | 2 | 2 | 2 | 2 |
| bsd | 24 | getuid | implemented |  | 1 | 1 | 6 | 6 |
| bsd | 25 | geteuid | implemented |  | 4 | 2 | 87 | 89 |
| bsd | 30 | accept | implemented |  |  | 1 |  |  |
| bsd | 32 | getsockname | implemented |  |  | 1 |  |  |
| bsd | 33 | access | implemented | 2 | 5 | 2 | 41 | 41 |
| bsd | 43 | getegid | implemented |  | 3 | 1 | 69 | 71 |
| bsd | 54 | ioctl | implemented | 2 | 2 | 2 | 2 | 2 |
| bsd | 58 | readlink | implemented |  | 2 |  |  |  |
| bsd | 73 | munmap | implemented | 9 | 9 | 9 | 12 | 12 |
| bsd | 74 | mprotect | implemented | 5 | 5 | 5 | 7 | 11 |
| bsd | 75 | madvise | stub: no-op |  | 66 | 16 | 248 | 194 |
| bsd | 92 | sys_fcntl | implemented | 19 | 20 | 19 | 26 | 26 |
| bsd | 97 | socket | implemented | 1 | 2 | 3 | 3 | 3 |
| bsd | 98 | connect | implemented | 1 | 2 | 2 | 3 | 3 |
| bsd | 104 | bind | implemented |  |  | 1 |  |  |
| bsd | 105 | setsockopt | implemented |  |  | 1 |  |  |
| bsd | 106 | listen | implemented |  |  | 1 |  |  |
| bsd | 116 | gettimeofday | implemented | 16 | 92 | 80 | 511 | 493 |
| bsd | 133 | sendto | implemented |  |  | 1 |  |  |
| bsd | 135 | socketpair | implemented |  |  | 1 |  |  |
| bsd | 153 | pread | implemented | 9 | 39 | 12 | 118 | 110 |
| bsd | 169 | csops | stub: CS_OPS_STATUS: valid|adhoc|get-task-allow; others EINVAL | 2 | 6 | 3 | 7 | 9 |
| bsd | 170 | csops_audittoken | stub: as csops |  | 14 |  | 42 | 36 |
| bsd | 186 | thread_selfcounts | stub: ENOTSUP (no PMC counters) |  |  |  | 2 | 2 |
| bsd | 194 | getrlimit | implemented |  |  |  | 1 | 1 |
| bsd | 197 | mmap | implemented | 36 | 37 | 36 | 42 | 43 |
| bsd | 199 | lseek | implemented |  | 64 | 3 | 195 | 175 |
| bsd | 202 | sysctl | implemented | 5 | 7 | 6 | 10 | 10 |
| bsd | 220 | getattrlist | implemented | 3 | 6 | 3 | 8 | 8 |
| bsd | 274 | sys_sysctlbyname | implemented | 1 | 1 | 1 | 1 | 1 |
| bsd | 286 | gettid | stub: ESRCH (no per-thread credentials) |  | 3 | 1 | 69 | 71 |
| bsd | 327 | issetugid | stub: 0 | 1 | 6 | 3 | 8 | 8 |
| bsd | 331 | __disable_threadsignal | stub: accepted |  |  | 1 |  |  |
| bsd | 334 | __semwait_signal | implemented |  |  |  | 10 | 10 |
| bsd | 336 | proc_info | implemented | 2 | 31 | 4 | 81 | 71 |
| bsd | 338 | stat64 | implemented | 57 | 486 | 471 | 722 | 751 |
| bsd | 339 | sys_fstat64 | implemented | 8 | 18 | 7 | 54 | 48 |
| bsd | 340 | lstat64 | implemented |  | 1 |  | 43 | 43 |
| bsd | 344 | getdirentries64 | implemented |  | 6 |  | 140 | 110 |
| bsd | 345 | statfs64 | implemented |  |  |  | 1 | 1 |
| bsd | 360 | bsdthread_create | implemented |  |  | 2 |  |  |
| bsd | 366 | bsdthread_register | implemented | 1 | 1 | 1 | 1 | 1 |
| bsd | 367 | workq_open | implemented |  | 1 | 1 | 1 | 1 |
| bsd | 368 | workq_kernreturn | implemented |  | 24 | 21 | 83 | 91 |
| bsd | 372 | thread_selfid | implemented |  | 2 | 4 | 9 | 7 |
| bsd | 374 | kevent_qos | implemented |  | 1 | 12 | 16 | 14 |
| bsd | 375 | kevent_id | implemented |  | 5 |  | 14 | 16 |
| bsd | 381 | __mac_syscall | stub: ENOSYS (no MAC policy) |  | 29 |  | 93 | 82 |
| bsd | 396 | read_nocancel | implemented |  | 2 |  | 2 | 2 |
| bsd | 397 | write_nocancel | implemented | 1 | 1 | 1 |  |  |
| bsd | 398 | open_nocancel | implemented | 1 | 14 |  | 77 | 68 |
| bsd | 399 | sys_close_nocancel | implemented | 1 | 14 |  | 67 | 58 |
| bsd | 406 | sys_fcntl_nocancel | implemented | 1 | 9 |  | 30 | 27 |
| bsd | 463 | openat | implemented |  | 46 |  | 301 | 307 |
| bsd | 478 | bsdthread_ctl | stub: accepted (QoS overrides are advisory) |  |  | 4 | 5 | 5 |
| bsd | 500 | getentropy | implemented | 1 | 1 | 1 | 1 | 1 |
| bsd | 515 | sys_ulock_wait | implemented |  | 1 |  | 1 |  |
| bsd | 516 | sys_ulock_wake | implemented |  | 15 | 8 | 235 | 275 |
| bsd | 544 | sys_ulock_wait2 | implemented |  | 8 | 8 | 176 | 214 |
| mach | -10 | _kernelrpc_mach_vm_allocate_trap | implemented | 63 | 481 | 480 | 556 | 591 |
| mach | -12 | _kernelrpc_mach_vm_deallocate_trap | implemented | 60 | 476 | 475 | 549 | 584 |
| mach | -14 | _kernelrpc_mach_vm_protect_trap | implemented | 316 | 534 | 516 | 697 | 709 |
| mach | -15 | _kernelrpc_mach_vm_map_trap | implemented | 9 | 10 | 12 | 11 | 12 |
| mach | -16 | _kernelrpc_mach_port_allocate_trap | implemented |  |  | 4 | 7 | 7 |
| mach | -18 | _kernelrpc_mach_port_deallocate_trap | stub: accepted; send-right refcounts are not tracked | 2 | 4 | 2 | 23 | 21 |
| mach | -19 | _kernelrpc_mach_port_mod_refs_trap | implemented | 3 | 5 | 4 | 6 | 6 |
| mach | -21 | _kernelrpc_mach_port_insert_right_trap | stub: accepted |  |  | 1 | 4 | 4 |
| mach | -22 | _kernelrpc_mach_port_insert_member_trap | implemented |  |  | 19 | 18 | 18 |
| mach | -23 | _kernelrpc_mach_port_extract_member_trap | implemented |  |  | 9 | 6 | 6 |
| mach | -24 | _kernelrpc_mach_port_construct_trap | implemented | 3 | 6 | 11 | 14 | 14 |
| mach | -25 | _kernelrpc_mach_port_destruct_trap | implemented |  |  | 2 | 1 | 1 |
| mach | -26 | mach_reply_port | implemented | 1 | 1 | 1 | 1 | 1 |
| mach | -28 | task_self_trap | implemented | 2 | 2 | 2 | 2 | 2 |
| mach | -29 | host_self_trap | implemented | 2 | 3 | 2 | 6 | 6 |
| mach | -33 | semaphore_signal_trap | implemented |  |  | 2 |  |  |
| mach | -36 | semaphore_wait_trap | implemented |  |  | 1 |  |  |
| mach | -38 | semaphore_timedwait_trap | implemented |  |  | 1 |  |  |
| mach | -40 | _kernelrpc_mach_port_get_attributes_trap | implemented |  |  |  | 2 | 2 |
| mach | -43 | mach_generate_activity_id | implemented |  |  |  | 1 | 1 |
| mach | -47 | mach_msg2_trap | implemented | 6 | 72 | 45 | 552 | 537 |
| mach | -50 | thread_get_special_reply_port | implemented |  | 3 |  | 6 | 5 |
| mach | -70 | host_create_mach_voucher_trap | stub: returns no voucher |  | 1 |  | 1 | 1 |
| mach | -76 | _kernelrpc_mach_port_type_trap | implemented |  |  | 6 | 16 | 16 |
| mach | -77 | _kernelrpc_mach_port_request_notification_trap | stub: accepted; notifications are never sent |  | 2 | 1 | 7 | 7 |
| mach | -89 | mach_timebase_info_trap | implemented | 1 | 1 | 1 | 1 | 1 |
| mach | -91 | mk_timer_create_trap | implemented |  |  | 3 | 4 | 4 |
| mach | -92 | mk_timer_destroy_trap | implemented |  |  | 1 |  |  |
| mach | -93 | mk_timer_arm_trap | implemented |  |  | 8 | 1 | 1 |
| mach | -94 | mk_timer_cancel_trap | implemented |  |  | 8 | 1 | 1 |
| mig | 200 | host_info | implemented | 1 | 1 | 1 | 1 | 1 |
| mig | 205 | host_get_io_main | implemented |  |  |  | 3 | 3 |
| mig | 206 | host_get_clock_service | implemented | 1 | 1 | 1 | 1 | 1 |
| mig | 412 | host_get_special_port | implemented |  | 1 |  | 1 | 1 |
| mig | 3218 | mach_port_set_attributes | implemented |  |  |  | 2 | 2 |
| mig | 3402 | task_threads | implemented |  |  |  | 1 | 1 |
| mig | 3405 | task_info | implemented |  | 1 |  | 6 | 6 |
| mig | 3409 | task_get_special_port | implemented | 1 | 2 | 2 | 3 | 3 |
| mig | 3410 | task_set_special_port | implemented | 1 | 1 | 1 | 1 | 1 |
| mig | 3418 | semaphore_create | implemented | 1 | 1 | 3 | 1 | 1 |
| mig | 3419 | semaphore_destroy | implemented |  |  | 1 |  |  |
| mig | 3603 | thread_get_state | implemented |  |  |  | 9 | 7 |
| mig | 4811 | mach_vm_map | implemented | 1 | 1 | 1 | 1 | 1 |
| mig | 4813 | mach_vm_remap | implemented |  |  |  | 1 | 1 |
| service-mig | 2809 |  | implemented |  |  |  | 2 | 2 |
| service-mig | 2873 |  | implemented |  |  |  | 1 | 1 |
| service-mig | 2877 |  | implemented |  |  |  | 1 | 1 |
| service-mig | 6001013 |  | implemented |  |  |  | 1 | 1 |
| helper | 0 | open | implemented | 8 | 8 | 8 | 9 | 9 |
| helper | 1 | close | implemented | 8 | 8 | 8 | 9 | 9 |
| helper | 2 | pread | implemented | 9 | 9 | 9 | 11 | 11 |
| helper | 4 | mmap | implemented | 36 | 36 | 36 | 40 | 40 |
| helper | 5 | munmap | implemented | 9 | 9 | 9 | 11 | 11 |
| helper | 7 | stat | implemented | 56 | 471 | 471 | 540 | 575 |
| helper | 8 | fcntl | implemented | 18 | 18 | 18 | 22 | 22 |
| helper | 13 | vm_allocate | implemented | 62 | 479 | 479 | 552 | 587 |
| helper | 14 | vm_deallocate | implemented | 58 | 473 | 473 | 544 | 579 |
| helper | 15 | vm_protect | implemented | 316 | 534 | 514 | 697 | 709 |
| helper | 22 | task_self_trap | implemented | 1 | 1 | 1 | 1 | 1 |
| helper | 26 | getProcessInfo | implemented | 2 | 2 | 2 | 2 | 2 |
| helper | 27 | errnoAddress | implemented | 194 | 1854 | 1854 | 2124 | 2264 |
| helper | 28 | mach_absolute_time | implemented | 2 | 2 | 2 | 4 | 4 |
| helper | 36 | getpid | implemented | 1 | 1 | 1 | 1 | 1 |
| helper | 49 | kdebug_is_enabled | stub: 0 | 22 | 403 | 403 | 468 | 471 |
| helper | 52 | amfi_check_dyld_policy_self | stub: all AMFI dyld policy bits allowed | 1 | 1 | 1 | 1 | 1 |
| helper | 53 | notifyMonitorOfMainCalled | implemented | 1 | 1 | 1 | 1 | 1 |
| helper | 54 | notifyMonitorOfImageListChanges | implemented | 1 | 1 | 1 | 3 | 3 |
| helper | 58 | fstat | implemented | 5 | 5 | 5 | 6 | 6 |
| helper | 61 | fsgetpath | **missing** | 8 | 8 | 8 | 8 | 8 |
| helper | 65 | notifyMonitorOfDyldBeforeInitializers | implemented | 1 | 1 | 1 | 1 | 1 |
| helper | 66 | sysctlbyname | implemented | 1 | 1 | 1 | 1 | 1 |
| service |  | com.apple.CARenderServer | **not provided** |  |  |  | 11 | 11 |
| service |  | com.apple.backboard.display.services | provided by Sable |  |  |  | 1 | 1 |
| service |  | com.apple.diagnosticd | **not provided** |  | 54 |  | 448 | 434 |
| service |  | com.apple.frontboard.systemappservices | **not provided** |  |  |  | 2 | 2 |
| service |  | com.apple.iohideventsystem | **not provided** |  |  |  | 1 | 1 |
| service |  | com.apple.logd | **not provided** |  | 1 |  | 1 | 1 |
| service |  | com.apple.system.notification_center | **not provided** |  | 1 |  | 1 | 1 |

The IOKit routines (`service-mig` 2809 `io_registry_entry_from_path`, 2873
`io_service_get_matching_service`, 2877 `io_server_version`) reach the IOKit
main port and fail with `kIOReturnUnsupported`. 6001013 is
`_BKSDisplayGetMainScreenInfo`.

Implemented beyond what these programs call: the BSD file, directory, stat,
socket, time, rlimit, sysctl (name and MIB, `name2oid`) and
`getdirentries64` surface in `bsd.rs`; psynch mutexes and condition variables;
`__semwait_signal`; semaphores, port sets, OOL descriptors, mk_timers and the
other traps in `mach.rs`. Every call Sable does not handle is logged as
`unimplemented bsd N (name)` / `mach -N (name)` / `MIG routine N (name)` with
its arguments and caller, and recorded as MISSING in the inventory.

Known deviations, all deliberate for now:

- No signal delivery. `sigaction` is accepted, nothing is ever delivered.
  `__pthread_kill` with SIGABRT exits the process.
- Port rights are not reference-counted, so dead-name and no-senders
  notifications are never sent. Vouchers are absent.
- One process: no `fork`/`posix_spawn`/`exec`, and Mach IPC does not cross
  process boundaries.
- `fsgetpath`, `getattrlist*` and xattrs return ENOTSUP/ENOATTR; dyld and
  Foundation fall back.
- Linux arm64 with 4 KiB pages only. The guest still sees 16 KiB Darwin pages,
  and every mapping is 16 KiB aligned.

## Milestone 2: UIKit and SwiftUI apps

Apps (`scripts/build-sim-apps.sh`): `UIKitTemplate`, Xcode's iOS App template
(UIKit, storyboards compiled with `ibtool`; sources in
`fixtures/sim/apps/UIKitTemplate`), and `SandboxDemo`, the SwiftUI demo from
Verbiflow/iphone-sandbox (fetched with `gh`, not vendored). Both launch on the
real Simulator.

How far they get under Sable: dyld_sim loads every image (UIKit pulls in
about 600 from the cache). libSystem, libobjc, Swift, Foundation, UIKitCore
and SwiftUI initialise. `UIApplicationMain` runs its preparations
(`BKSDisplayServicesStart` succeeds against Sable's display services; IOKit
and the HID/frontboard lookups fail softly), and then the main thread waits in
`GSEventRunModal` → `CFRunLoopRun` with the workqueue idle. Nothing crashes;
the app is waiting for FrontBoard to create its scene. No `UIWindowScene`
exists, so the scene delegate, `viewDidLoad` and SwiftUI's body never run.

Services the apps look up (bootstrap inventory): `com.apple.backboard.display.services`
(provided), `com.apple.frontboard.systemappservices`, `com.apple.CARenderServer`,
`com.apple.iohideventsystem`, `com.apple.logd`, `com.apple.diagnosticd`,
`com.apple.system.notification_center`, plus the IOKit main port.

Ranked blockers to a first rendered frame (CPU only):

1. **A scene from FrontBoard.** UIKit asks `com.apple.frontboard.systemappservices`
   (FBSWorkspace over BSServiceConnection/XPC) for its scene and waits.
   This is the next piece of work. Smallest path: a Sable-provided FrontBoard
   stand-in in `services.rs` that implements the FBSWorkspace endpoint for one
   foreground scene with fixed settings (screen size, scale, orientation,
   foreground/active), using the XPC wire codec Sable already has. Running
   the real SpringBoard (which hosts FrontBoard) under Sable is much larger
   and needs multi-process Mach.
2. **Rendering without CARenderServer, in-process.** On the real Simulator,
   UIKit gets a remote CAContext from backboardd's render server, which
   renders with Metal. Linux has no GPU, so `CARenderer`/Metal is out. UIKit
   already has a local-CAContext path (`UIKIT_DID_NOT_RECEIVE_A_LOCAL_CACONTEXT…`).
   Proposed: leave `com.apple.CARenderServer` unprovided so the app's layers
   stay in a local context, and render the key window's layer tree on the CPU
   with `-[CALayer renderInContext:]` (CoreGraphics) from a small Sable agent
   dylib inserted with `DYLD_INSERT_LIBRARIES`. The agent observes the
   CATransaction commit and writes frames into Sable's existing shared-memory
   frame ring. The app binary stays unmodified.
3. **HID** (`com.apple.iohideventsystem`, BKSHIDEventDeliveryManager): needed
   for input, not for the first frame.
4. **Kernel semantics the scene/XPC path will hit next:** port-right
   reference counts with dead-name/no-senders notifications (XPC connection
   lifetime), signal delivery, vouchers.
5. **Real daemons instead of stand-ins** (backboardd, cfprefsd, logd,
   launchd_sim): needs Mach IPC across Sable processes (a port-namespace
   broker) and `posix_spawn`. Not on the critical path for an in-process first
   frame.

## Not verified

- Only the iOS 27.2 (24B8117) runtime, only OrbStack's Linux 7.0 arm64 VM on
  an M3 Max. Nothing ran on Graviton or any non-Apple host. Whether to run
  Apple's runtime on non-Apple servers is a licensing decision, not made here.
- No frame is rendered yet; milestone 2 is partial.
- Launch time was not profiled. On this heavily loaded Mac a UIKit launch to
  the run loop took 6–25 s; the two Foundation tools together take about 3 s
  in the test.
- The interpreter and JIT engines do not run simulator binaries; `sable sim`
  is native only.
