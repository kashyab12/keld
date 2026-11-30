# Real iOS Simulator runtime under Sable

`sable sim` runs unmodified iOS Simulator binaries (arm64 Mach-O, platform
IOSSIMULATOR, built with the `iphonesimulator` SDK) on Linux arm64, natively,
with Apple's own simulator runtime: `dyld_sim`, the simulator dyld shared
cache (libSystem, libdispatch, libobjc, libxpc, CoreFoundation, Foundation,
UIKit, SwiftUI, ...). The three libraries a simulator process loads from the
macOS host (`libsystem_kernel`, `libsystem_platform`, `libsystem_pthread`)
are Sable's own ([libsystem.md](libsystem.md)), so the host needs no macOS
files. Sable
plays the two roles the Mac normally plays: the XNU kernel and the macOS host
dyld. Code: `modules/sable/src/darwin/`.

Status (iOS 27.2 runtime 24B8117, Docker linux/arm64 on an Apple-silicon Mac):

- Milestone 1 is done. Two unmodified command-line tools that use the real
  Foundation print exactly what the real Simulator prints
  (`scripts/real-runtime.sh`, `tests/real_runtime.rs`), and so does a probe
  of the host libraries' observable behaviour (`libsystem_probe`).
- No macOS files: the three host libraries are Sable's own
  ([libsystem.md](libsystem.md)). The tests run in a container with no macOS
  binary in it, and the apps' frames equal those rendered with Apple's host
  libraries.
- Milestone 2: the Xcode-template UIKit app and the SwiftUI SandboxDemo get
  a real `UIWindowScene` through FrontBoard's local workspace, lay out, and
  render on the CPU into Sable's frame ring at the device's screen size.
  Below the status bar their frames match real Simulator screenshots pixel
  for pixel except where noted. Taps from Sable's `--input` go through
  UIKit's own HID event path; SandboxDemo's counter changes exactly as on
  the Simulator. See "Milestone 2" below.

## Running

```sh
# on the Mac: build fixtures and apps, check the fixtures on the real Simulator, run the tests in arm64 Docker
scripts/real-runtime.sh                 # --update rewrites fixtures/sim/*.expected from the Simulator
scripts/build-sim-apps.sh OUT_DIR       # UIKitTemplate.app and SandboxDemo.app

# inside linux/arm64 (the runtime root mounted read-only)
SABLE_SIM_CACHE=/sim/cache \
  sable sim --root /sim/root /path/to/tool [args]

# an app, with the agent, a frame ring and touch input
sable sim --root /sim/root --device-type "/sim/iPhone 18 Pro.simdevicetype" \
  --agent /sim/agent/libSableAgent.dylib \
  --frame-ring /run/app.ring --frame-notify /run/app.notify --input /run/app.input \
  /apps/SandboxDemo.app/SandboxDemo

scripts/build-sim-agent.sh OUT_DIR        # libSableAgent.dylib (built on the Mac, stays there)
scripts/frame-tool.py png F.bgra W H OUT.png | diff A.png B.png [--rows=Y0:Y1] | ring RING DIR
scripts/density.sh --device UDID APP.app N   # N copies in linux/arm64 Docker: launch, CPU, memory
```

`sable sim` options for apps:

| option | meaning |
|---|---|
| `--device-type DIR.simdevicetype` | the CoreSimulator device type; MobileGestalt answers (corner radius, home button type, ...) come from its `capabilities.plist`, as on the Simulator |
| `--agent DYLIB` | insert Sable's agent (FrontBoard scene, CPU frames, input); the guest sees `SABLE_AGENT_HOST` |
| `--frame-ring F --frame-notify FIFO [--frame-slots N]` | shared-memory frame ring sized to the app's screen; one `frame slot` line per presented frame on the FIFO |
| `--frames DIR` | without a ring: `NNNN.bgra` (BGRA8 premultiplied sRGB) plus `NNNN.txt` (`W H`) |
| `--input FIFO` | JSON lines `{"type":"touch","phase":"began"\|"ended","x":X,"y":Y}` in points, or `{"type":"quit"}` |
| `--zygote DIR` | launch through a fork server: fork this launch from a template of the app kept in `DIR` (built on first use). See "Launch and the fork server" |

The display comes from the device type given with `--device-type`:
- Screen size, scale, corner radius, Dynamic Island, home button and artwork
  subtype come from its `capabilities.plist`.
- Safe areas, periphery and the home-affordance allowance come from
  `+[UISApplicationSupportDisplayEdgeInfo defaultDisplayEdgeInfo]`, UIKit's
  own computation for that device from its MobileGestalt answers.
- The display's exclusion area (the sensor housing under the Dynamic Island)
  comes from SpringBoard's own system-aperture metrics
  (`SBUISystemApertureLayoutMetrics` in SpringBoardUIServices, which know
  each device, the Simulator's included): it makes UIKit lay the status bar
  out split around the island, as on the device.
- The status bar height is UIKit's own for the screen
  (`+[_UIStatusBar intrinsicContentSizeForTargetScreen:...]`), except 32 pt on
  home-indicator iPads (SpringBoard's iPadOS 27.2 value; UIKit's layout says
  24), and the island is what bars avoid.

`SABLE_SCREEN_WIDTH`/`HEIGHT`/`SCALE`, `SABLE_SAFE_TOP`/`BOTTOM`,
`SABLE_PERIPHERY_TOP`, `SABLE_STATUS_BAR_HEIGHT`,
`SABLE_HOME_AFFORDANCE_ALLOWANCE`, `SABLE_CORNER_RADIUS` and
`SABLE_REFRESH_RATE` override them (pass them with `SIMCTL_CHILD_`). Without
a device type the defaults are an iPhone 18 Pro.
Debugging: `SABLE_AGENT_DUMP=1` (scene settings, screen, view hierarchy at
the first frame), `SABLE_AGENT_STATS=1` (renders and render time every 10 s),
`SABLE_AGENT_LOG_EVENTS=1` (touches as UIKit dispatches them). On the real
Simulator, for comparisons, the same dylib only observes:
`SABLE_AGENT_PROBE=1` logs the scene settings and view hierarchy (and with
`SABLE_AGENT_PROBE_OUT=f` saves the settings as a profile that
`SABLE_SCENE_PROFILE=f` replays under Sable), `SABLE_AGENT_INPUT=f.jsonl`
replays touches through the same event path.

Environment:

| variable | meaning |
|---|---|
| `SABLE_SIM_HOST_LIBS` | use the `libsystem_{kernel,platform,pthread}.dylib` in this directory instead of Sable's own, e.g. copies of a Mac's `/usr/lib/system` to compare ([libsystem.md](libsystem.md)) |
| `SABLE_SIM_DYLD_CACHE` | the runtime's dyld shared cache directory, for runtimes that ship none (iOS 26 and earlier): the one CoreSimulator built on the Mac ("Runtime versions") |
| `SABLE_SIM_CACHE_OVERRIDDEN` | `1`: leave dyld's `dyld_shared_cache_some_image_overridden` answer alone (by default Sable makes it 0, so Swift and ObjC use the cache's tables; darwin/cacheopt.rs) |
| `SABLE_SIM_CACHE` | writable directory for the TPIDRRO rewrite index and the prefetch lists. `sable runtime import` fills the index (`sable sim --index-patches DIR CACHE_FILE...`); without it the first launch scans the 2 GB cache text once and later launches reuse the list |
| `SABLE_SIM_HOME` | the simulated device's home (`HOME`, `CFFIXED_USER_HOME`, `TMPDIR`); default `/tmp/sable-sim-home` |
| `SIMCTL_CHILD_X=v` | passes `X=v` to the guest, as `simctl spawn` does |
| `SABLE_TRACE=1` | every BSD call, Mach trap, MIG routine, helper call and kevent change, with results |
| `SABLE_BT_CALLS=-18,47` | guest backtrace for these `x16` values |
| `SABLE_WATCHDOG=N` | after N s, every guest thread prints where it is (guest PC, or the call it is blocked in) |
| `SABLE_INVENTORY=f.tsv` | write the call inventory on exit |
| `SABLE_EXIT_AFTER=N` | stop after N s (for apps), status 124 |
| `SABLE_NETWORK=off\|loopback\|on\|open` | the app's network: none, its own loopback (default; needs user namespaces), the internet without private, link-local and metadata addresses, or the host's network unfiltered. sabled sets it from `SABLE_PHONE_NETWORK` (default `on`) |
| `SABLE_DAEMONS=off`, `SABLE_DAEMON_SERVICES=a,b` | the runtime's daemons behind the Mach bridge (default service: `com.apple.trustd`; [daemons.md](daemons.md)) |
| `SABLE_CPUS=N` | the CPUs this phone may use (hw.ncpu, QOS_MAX_PARALLELISM, the workqueue's constrained pool); default: affinity mask and cgroup quota. sabled sets it from `SABLE_PHONE_CPUS` (default 1) |
| `SABLE_KSTATS=N` | every N s, log guest memory by VM tag (mapped/resident), Mach ports by kind with queued messages, kqueues and stranded workloops; `SABLE_KSTATS_DISPATCH=1` adds the commonest `dc_func` in libdispatch's continuation heap (for leaks) |
| `SABLE_TIMING=1` | launch milestones on stderr, `[timing] +N ms NAME (cpu N ms)`: entering dyld_sim, before initializers, main, first frame |
| `SABLE_PROFILE=FILE` | sample every thread's CPU at 1 kHz until the first frame (or exit) and write the samples with guest stacks; `scripts/sim-profile.py ROOT FILE [--callers FN]` summarizes them |
| `SABLE_ZYGOTE_PIDFILE=F` | with `--zygote`: write the pid of the process running the app (the forked child) to F |
| `SABLE_SIM_PREFETCH=0` | do not record or prefetch the runtime ranges a launch touches (see "Cold start from disk") |
| `SABLE_SIM_PREFETCH_THREADS`, `_CHUNK_KB`, `_GAP_KB`, `_WAIT` | prefetch tuning: reader threads (8), read size (256 KB), merge distance when recording (256 KB), `_WAIT=1` holds dyld until its own phase is read (off; slower) |
| `SABLE_ZYGOTE=0` | (sabled) launch real-runtime apps without the fork server |
| `SABLE_ZYGOTE_IDLE=S` | a template exits after S seconds without a launch (1800; 0 never) |
| `SABLE_ZYGOTE_MAX_MB=M` | parked templates' private dirty memory, at most (512); clients stop the least recently used beyond it |
| `SABLE_ZYGOTE_FORK_AT=main` | park templates at `main` instead of before the initializers (measurement only: children then share one seeded RNG, see below) |
| `SABLE_TRAP=signal` | guest calls trap with SIGSYS instead of the default direct calls (darwin/direct.rs: svc rewritten into islands; about 20x cheaper per call) |
| `SABLE_SECCOMP=off` | no syscall allowlist; guest calls are still trapped (debugging only) |
| `SABLE_SANDBOX=off\|strict` | turn off every sandbox layer, or refuse to run when one cannot be applied ([security.md](security.md)) |
| `SABLE_NETWORK=off\|loopback\|on` | the app's network: none, a private loopback (default), or the host's |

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
`x8` names, so Sable records the host's own executable mappings (Sable,
glibc, ld.so, the vDSO) before mapping any guest code, and its seccomp filter
returns `SECCOMP_RET_TRAP` for every syscall issued from anywhere else. Each
guest `svc` therefore arrives as SIGSYS with the guest registers in the
signal frame, and guest instructions are left untouched. Syscalls from the
host ranges meet an allowlist by number and argument, because guest code can
branch into host code; Landlock, namespaces and mseal complete the sandbox
([security.md](security.md)). `x16` selects the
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
to Sable's own, embedded in the binary (`hostlibs.rs`).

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

Port rights follow XNU (`ports.rs`) for receive rights the guest allocates
(`mach_port_allocate`, `construct`, `mach_reply_port`). Every send right to
those is made by this task, so the counts are exact:
- send and dead-name user references, kept through deallocate, mod_refs,
  insert_right, extract_right and message dispositions (send rights in queued
  messages count until received);
- send-once rights as names of their own;
- when a receive right dies, its send rights become dead names and dead-name
  requests are notified;
- no-senders and send-once notifications;
- port-set status;
- queue limits set with MPO_QLIMIT or MACH_PORT_LIMITS_INFO: senders wait,
  or get MACH_SEND_TIMED_OUT.

Kernel and service ports get rights from places Sable does not count (MIG
replies, bootstrap lookups, `mach_thread_self`), and libdispatch treats a
failed `mach_port_deallocate` as a crash, so operations on them stay lenient.
`fixtures/sim/mach_ports_tool.m` and `kevent_tool.m` print what the real
Simulator prints.

### Threads, libdispatch and kqueue

`bsdthread_create` and every workqueue thread are real host threads entering
guest code with XNU's register and stack layout. `workq_kernreturn` keeps a
pool: requests wake parked threads or create new ones (up to 64), and
THREAD_RETURN parks a thread inside its own signal handler until there is
work, then re-enters `_pthread_wqthread` with WQ_FLAG_THREAD_REUSE.
WQOPS_QUEUE_REQTHREADS brings up as many threads as asked (the count is the
third argument): libdispatch asks a root queue again only once every thread
it asked for has arrived (`dgq_pending`), so fewer starve that queue for good.
REQTHREADS2 threads carry WQ_FLAG_THREAD_COOPERATIVE (Swift's cooperative
pool). As in XNU's workqueue:

- Constrained requests (not overcommit, kevent, workloop, manager or
  cooperative) run only while fewer than the CPU count of constrained threads
  at that QoS or above are active. A worker blocked in a receive, wait, sleep
  or read does not count, and a held request gets a thread after 50 ms
  anyway.
- WQOPS_SHOULD_NARROW answers from the same count.
- A thread idle for 5 s (500 ms while more than the CPU count are idle) is
  retired, keeping one: it re-enters `_pthread_wqthread` with
  `nkevents == -1` (WQ_SETUP_EXIT_THREAD) and libpthread exits it.

The CPU count is the CPUs the phone may use: the process's affinity mask
capped by its cgroup CPU quota, or `SABLE_CPUS`. hw.ncpu, hw.activecpu,
QOS_MAX_PARALLELISM and the constrained pool all follow it. sabled gives each
phone `SABLE_CPUS` from its own `SABLE_PHONE_CPUS` (default 1). A phone is
one tenant of a shared host, and CoreAnimation's CPU renderer fans every
frame out with `dispatch_apply`. On a real iOS 27.2 Simulator (EC2 M4)
UIKitTemplate and SandboxDemo use 2-5 threads, idle or animating. With 32
SandboxDemo phones animating on a c8g.4xlarge:

| CPUs per phone | threads | CPU per phone | anonymous memory | fps |
|---|---|---|---|---|
| 16 (every host CPU) | 25 | 13.5% | 141.0 MB | 59.5 |
| 2 | 6 | 7.0% | 138.5 MB | 59.5 |
| 1 (sabled's default) | 4 | 4.1% | 138.2 MB | 59.6 |

The kqueue service thread also fires mk_timers, so a phone's host threads are
that one plus its guest threads.

libdispatch on this runtime requires the kevent workqueue and workloops, so
`kq.rs` implements both. It handles kevent, kevent64 and kevent_qos for
EVFILT_USER, MACHPORT, TIMER, READ and WRITE (others register but never fire).
Knotes on the workqueue kqueue are delivered to workqueue threads in the
kevent list XNU puts below the `pthread_t`. There is at most one event-manager
thread at a time. Mach ports are reported as `MACH_RCV_TOO_LARGE` with size
and identity, and libdispatch then receives the message itself. A host service
thread watches timers, fds and queues.

`kevent_id` workloops follow XNU's kqworkloop (bsd/kern/kern_event.c, read for
its semantics):

- One thread-request knote per workloop. Attaching or touching it activates it,
  delivering it consumes that (EV_CLEAR). Every workloop change is first
  checked against the queue's state word (`ext[ADDR]`, `ext[MASK]`,
  `ext[VALUE]`); a stale one changes nothing and reports ESTALE, unless
  NOTE_WL_IGNORE_ESTALE hides it.
- An owner: the thread holding the queue's drain lock outside a servicer (a
  `dispatch_sync` owner, or `dispatch_resume` taking the lock).
  NOTE_WL_DISCOVER_OWNER names it from the lock word; NOTE_WL_END_OWNERSHIP
  from the owner ends it, even on a stale change. No servicer is brought up
  while a workloop has an owner. libdispatch counts on that when it takes a
  queue off its workloop (clears DISPATCH_QUEUE_ENQUEUED) before deleting the
  thread request. Delivering the request in that window is libdispatch's
  "BUG IN LIBDISPATCH: Invalid wlh state".
- One servicer at a time. The workqueue thread that takes the item processes
  the workloop just before it enters the guest: it checks for an owner, takes
  the thread request and the ready knotes, and binds. The servicer stays bound
  until WQOPS_THREAD_WORKLOOP_RETURN, also while it sync-waits. Its deferred
  changes that fail (a stale ASYNC_LEAVE) come back to it as EV_ERROR events
  carrying the state the kernel read, and it runs again with them.
- Sync knotes per waiter thread. NOTE_WL_SYNC_WAIT blocks until the knote is
  woken or deleted. A wake before its wait is kept, SYNC_END deletes it, and a
  missing knote is ENOENT.

A thread request handed out for a queue that is not enqueued is logged ("kq:
workloop ... gets a thread request but its queue is not enqueued"), like
XNU's KEVENT_PANIC_ON_NON_ENQUEUED_PROCESS. `tests/kernel.rs` stresses all of
this with `fixtures/sim/stress/wlstress.c` and `wqstress.c`, and soaks an
animating app for flat memory (`SABLE_SOAK_SECS=600`).

### Kernel conformance

`scripts/kernel-conformance.py` runs the runtime's own command-line tools
(xmllint, tidy, tab2space, truncate, defaults, notifyutil, df, swift-inspect,
symbols, atos, ...) with fixed inputs on the real Simulator (`oracle`) and
under Sable (`sable`), then compares exit status, normalized stdout and
stderr, and the files each tool left (`diff`). The Simulator's results are in
`fixtures/conformance/sim.json`; `tests/kernel.rs`
`runtime_tools_print_what_the_simulator_prints` fails on any new divergence.
`simctl spawn /usr/bin/X` runs the Mac's own X when macOS has one, so the
oracle runs the runtime's binaries through a symlink tree.

43 cases, 39 match. The four that differ are known:
- `notifyutil` and `defaults write` need notifyd and cfprefsd, which Sable
  does not run yet;
- libxml2 probes `/etc/xml/catalog`, which exists on a Linux host (the sandbox
  refuses it) but not on macOS.

Fixed along the way:
- a path the sandbox refuses but that does not exist reads as ENOENT, not
  EACCES;
- `sandbox_check` reports a Simulator process as unsandboxed (`log` refused
  to run);
- ATTR_VOL_SPACEUSED is an `off_t` (df reported nothing used, and later
  volume attributes were shifted).

### Signals

Darwin signals for guest code follow XNU (`signal.rs`).
- Signal numbers are Darwin's wherever the guest sees them. kill to another
  process sends the Linux number.
- Dispositions carry the trampoline libsystem_platform registered with them.
  Ignored signals are discarded when generated.
- Each guest thread has a mask, a pending set and an alternate stack.
  Process-directed signals (kill, ITIMER_REAL alarms) go to a thread that
  does not block them.
- A signal is delivered when a Darwin call returns to the guest, from either
  a Linux signal frame or the direct-call context. The guest's general,
  FP/SIMD and flag registers go into a Darwin `mcontext64` on its stack (the
  alternate one with SA_ONSTACK), with a `ucontext` and `siginfo`. The thread
  enters `_sigtramp` (x0 handler, x1 infostyle, x2 signal, x3 siginfo, x4
  ucontext, x5 token), which calls the handler and `sigreturn`.
- A call the signal interrupted restarts with SA_RESTART, or returns EINTR.
  An interrupted mach_msg returns MACH_RCV_INTERRUPTED and libsystem retries
  the receive.
- Another thread is reached with host signal 42 (SIGRTMIN+8). In guest code
  the handler runs at once. In a blocking call the wait returns (host calls
  get EINTR, Sable's waits poll) and the call's exit delivers it.
- sigsuspend, sigpending, sigaltstack and setitimer/getitimer (ITIMER_REAL,
  fired by the kqueue service thread) are implemented. The default action
  ends the process with exit status 128 + the Linux signal number.

`fixtures/sim/signal_tool.m` prints what the real Simulator prints. Under
xjit (x86_64) signals stay pending: delivery needs the translator's frame
accessors.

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
XPC between threads. trustd is the runtime's own, run as a separate Sable
process behind a Mach bridge, and networking (interfaces, routing sockets,
name resolution) is answered by the Darwin layer: [daemons.md](daemons.md).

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
| bsd | 381 | __mac_syscall | Sandbox `mach-lookup` checks answered (denied unless Sable provides the service); others ENOSYS |  | 29 |  | 93 | 82 |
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
Verbiflow/iphone-sandbox (fetched with `gh`, not vendored). Both are
unmodified.

### The agent

On the Simulator, SpringBoard (FrontBoard), runningboardd, backboardd and the
render server give an app its scene, its display, its input and its pixels.
Sable's agent (`modules/sable/agent/SableAgent.m`, original code, inserted
with `--agent`) plays their part inside the app process, using the app's own
frameworks:

- **Scene.** `FBSceneManager` (FrontBoard's local workspace) creates one
  foreground `UIApplicationSceneSpecification` scene for the app itself, with
  the device's scene settings (frame, safe areas, periphery, status bar
  height, corner radius, light style). `createSceneWithDefinition:` activates
  it and FrontBoard's local client hands it to
  `-[UIApplication workspace:didCreateScene:]`: the real `UIWindowScene`, scene
  delegate, `viewDidLoad` and SwiftUI body all run.
- **Process identity.** Without runningboardd `+[RBSProcessHandle currentProcess]`
  is an inert handle (pid -1) that FrontBoard rejects; the agent builds this
  process's handle (pid, embedded-application identity, audit token).
- **Display.** A `FBSDisplayConfiguration` with the identity of the device's
  built-in main display (type main, id 1: a virtual display makes UIKit
  treat the screen as external and rectangular), made UIKit's main screen.
  The launch display context SpringBoard would send
  (`UISDisplayContext`: safe areas, `homeAffordanceOverlayAllowance`, artwork
  subtype) answers `-[UIScreen _displayInfoProvider]`; UIKit sizes the tab bar
  from it. The display corner radius comes from the device type
  (`--device-type`) or `SABLE_CORNER_RADIUS`.
- **Rendering.** `CARenderServer` stays unprovided; remote `CAContext`s
  become local ones. Frames come from QuartzCore's own compositor, the
  render server's `CA::OGL` renderer, running on its CPU backend
  (`CA::OGL::SWContext`, `kCARenderSoftwareCallbacks`):
  - A `CARenderer` made with `_initWithOptions:` gets a software context from
    `CARenderOGLNew(&kCARenderSoftwareCallbacks, …)`.
  - The frame buffer is its destination (`CARenderSoftwareSetDestination`).
    Feature bits 0 and 1 make rows and textures top-down.
  - It renders a display context of the agent's own, as the system
    compositor does: a root layer scaling points to pixels hosts the app
    window's context through a `CALayerHost`.
  - `updateBounds` is the region that changed since the last frame. Only
    that region is rendered, presented, and rewritten in the frame ring.
  - Animations run in the compositor, so the next frame is scheduled at
    `CARenderUpdateGetNextTime`, on the display's frame grid. An idle app
    renders nothing.
  - `SABLE_RENDERER=cg` falls back to `-[CALayer renderInContext:]`
    (CoreGraphics, with no backdrops or glass).
- **Display links.** No render server means no `CADisplay` and no vsync. The
  agent's `CADisplayLink` subclass ticks from a run-loop timer at the refresh
  rate (parked while paused) and asks for a frame after each tick, so
  animations on any thread (SwiftUI's AsyncRenderer) are shown to their end.
- **Input.** Each touch from `--input` becomes an IOHIDEvent digitizer event
  (hand plus finger, display integrated, aimed at the key window's context)
  enqueued with `-[UIApplication _enqueueHIDEvent:]`: UIKit's event fetcher,
  `UIEventDispatcher`, hit testing, gesture recognizers and controls handle it
  as a finger from backboardd.

The agent talks to Sable with `svc #0x80`, `x16 = 0x0AB20000 + n`:
`0` present(pixels, w, h, stride), `1` wait_event(record), `2` log(cstring)
(`darwin/agent.rs`). Kernel pieces milestone 2 needed: sink ports for the
BackBoard HID and keyboard XPC services (check-in accepted, synchronous
requests answered with an empty reply), Mach port contexts, task_for_pid(self),
`mach_vm_copy`, EV_CLEAR workloop thread requests, launchd's "no such service"
(113), and port sets: a port may be in several sets (CFRunLoop puts its wakeup
port in every mode's set; with move semantics a second mode silently broke
cross-thread `CFRunLoopWakeUp`).

### Results

Gate: Sable's first frame against a real Simulator screenshot of the same app
on the same device type (iPhone 18 Pro, 1206×2622, both sRGB, compared per
pixel on each channel with `scripts/frame-tool.py diff`):

| app | region | identical | within 2 | within 8 | mean abs diff |
|---|---|---|---|---|---|
| UIKitTemplate | full frame | 99.7862% | 99.7874% | 99.7896% | 0.471/255 |
| UIKitTemplate | below the status bar (rows 162..2622) | 100.0000% | 100% | 100% | 0 |
| SandboxDemo | full frame | 92.3843% | 95.9672% | 97.9143% | 4.072/255 |
| SandboxDemo | content (rows 162..2373) | 99.7119% | 99.8565% | 99.8688% | 0.0316/255 |

What differs, and why:

- Rows 0..162 (status bar, Dynamic Island): SpringBoard's UI, not part of an
  app's frame.
- SandboxDemo rows 2373..2622: the floating tab bar's liquid-glass platter and
  its items. `renderInContext:` does not draw `CABackdropLayer` or glass
  materials; the tab bar's frame (0 791; 402 83) matches the device.
- SandboxDemo, 3,498 pixels in rows 1261..1434: the edges of the −/+ capsule
  buttons. CoreGraphics draws continuous-corner capsules with small flat
  spots where the curve meets the sides.

Input gate: a tap on SandboxDemo's "+" at (251, 449) pt, through Sable's
`--input`, and the same touch on the real Simulator (replayed in the app
with `SABLE_AGENT_INPUT`, the same event path), compared in the content
region (rows 162..2373): before the tap 99.7119% identical, after it 99.7119%
identical (mean abs diff 0.0316/255); the counter goes from 0 to 1 on both,
and on both the touch-down highlights the button before the touch-up.

### Cost: N copies in linux/arm64 Docker

`scripts/density.sh --device UDID SandboxDemo.app N` runs N SandboxDemo
instances in one container (OrbStack's Linux 7.0 arm64 VM: 14 CPUs, 7.8 GB),
each with its own frame ring and input FIFO. It measures:

- launch: spawn to the first frame
- idle CPU: over 20 s, starting 30 s after the last first frame
- CPU per presented frame: during 10 taps, 1 s apart, each animating the
  button and the counter
- memory: `smaps_rollup` after the idle period

The Mac was shared and heavily loaded throughout (load average 40 to 420,
mostly other work), so the times are upper bounds.

| N | launch (median) | idle CPU per app | CPU per frame | RSS per app | PSS per app | USS per app | PSS, all apps |
|---|---|---|---|---|---|---|---|
| 1 | 9.3 s | 0.2% | 118 ms | 187 MB | 186 MB | 185 MB¹ | 181 MB |
| 4 | 6.2 s | 0.0% | 69 ms | 131 MB | 71 MB | 51 MB | 279 MB |
| 8 | 9.5 s | 0.03% | 113 ms | 222 MB | 72.5 MB | 51 MB | 567 MB |
| 4, 1× (402×874) | 8.6 s | 0.0% | 12 ms | 239 MB | 82 MB | 30 MB | 321 MB |

¹ With one instance the framework pages it maps are counted as private
clean; only 49 MB of it is private dirty.

**What's shared.** The dyld shared cache and the runtime's files are file
mappings. Their clean pages live once in the page cache and are shared by
every instance mapping the same file, even across containers, because the
runtime is bind-mounted read-only. The TPIDRRO_EL0 rewrite dirties only the
pages it changes. The 2 GB cache text has one such word, about 4.7 MB
private per instance in total. Each app's private memory is about 51 MB,
including two 12.6 MB frame buffers at 3×.

**The real Simulator on the same Mac**, one booted iPhone 18 Pro running
SandboxDemo:
- 192 processes (launchd_sim and its daemons)
- 2,322 MB dirty memory (`footprint` TOTAL)
- 2.7% of a core when idle

**What dominates.** CPU rendering: `renderInContext:` of the full window at
3× costs 69–118 ms of CPU per presented frame on this loaded machine, so a
60 fps animation would need several cores. At 1× it costs 12 ms. Idle apps
cost nothing.

Two bugs found while measuring, both fixed:
- Cache maintenance after patching ran over the whole 2 GB cache text,
  faulting all of it in on every launch (1.77 GB RSS per app).
- Rendering from the run loop left an implicit CATransaction open, which
  kept the app at 100% of a core while idle.

Still to do for density: render only damaged regions, cap the frame rate, and
choose the output scale per client.

### The status bar

On the device and in the Simulator SpringBoard draws the status bar. The agent
draws UIKit's own status bar view (`_UIStatusBar`, the class SpringBoard's is
built on) in the app process, on top of the key window's layers:

- UIKit picks the layout for the screen: `DynamicSplit` around the island,
  `LegacyPhone` on home-button phones, `RoundedPad` on iPads.
- The data is fixed, as `simctl status_bar override` fixes the Simulator's:
  the clock at 9:41, a full battery, three Wi-Fi bars, four "no service" dots
  beside the island and "Carrier" on home-button phones, and the date on
  iPads. Frames and screenshots are then the same from one minute to the
  next, which tests and frame comparisons rely on (the zygote and host-library
  comparisons check whole frames). `SABLE_STATUS_TIME=live` shows the time of
  day; `SABLE_STATUS_TIME`, `SABLE_STATUS_BATTERY`, `SABLE_STATUS_CHARGING`,
  `SABLE_STATUS_WIFI`, `SABLE_STATUS_CELLULAR=0` and `SABLE_STATUS_DATE`
  change it; `SABLE_STATUS_BAR=0` turns it off. Through sabled each phone has
  its own (`POST /v1/devices/{d}/status_bar`, from the app's next launch).
- Notched iPhones (no island) get SpringBoard's notch as their exclusion
  area, from the device type's sensor-bar class (measured in the Simulator:
  227×32 pt for iPhone 11 and XR, 209×30 for X, XS and 11 Pro, 161.33×33.67
  for iPhone 12 to 16e). UIKit then lays the bar out split around it, as the
  Simulator does (iPhone 11: `Split828`, status bar ink matched 66.2%).
- SpringBoard's iOS 27 battery is the solid body UIKit draws in percentage
  mode, without the number: the agent asks for percentage mode and hides the
  number.
- It follows the app: hidden when the app hides it and on phones in landscape,
  light or dark content as the app asks, and the clock moves on each minute.
- It sits in the app's context, not beside the app's `CALayerHost` in the
  display context: any sibling of the host made QuartzCore render the whole
  app as an offscreen group, in every band (a full frame went from 7.7 to
  12.2 ms). Its items' idle gaussian blurs (radius 0, for UIKit's
  transitions) are dropped, and the battery (masked shape layers, an
  offscreen pass in every frame: 2.5 ms of a full frame) is drawn once into a
  bitmap that stands in for it until the next update.

Screenshots of the Simulator, like screenshots of a device, show neither the
home indicator nor the Dynamic Island in portrait (both are SpringBoard
windows the screenshot leaves out), so Sable's frames don't draw them either.

Against the Simulator (iOS 27.2, SandboxDemo, clock pinned to 9:41, cellular
off, measured on Graviton with the Simulator's screenshots from this Mac).
"Ink" is the share of the Simulator's non-white status bar pixels Sable
matches within 8/255; before this work it was 0% (no status bar).

| Device | Status bar ink matched | Status bar rows identical | Below the bar identical / within 8 |
|---|---|---|---|
| iPhone 18 Pro | 76.8% | 98.35% | 90.87% / 99.62% |
| iPhone 17 Pro | 72.6% | 97.99% | 90.87% / 99.62% |
| iPhone SE (3rd generation) | 71.9% | 96.97% | 88.65% / 99.44% |
| iPad Pro 11-inch (M5) | 6.2% | 91.75% | 98.12% / 99.86% (93.44% / 96.73% before: the app ran with the phone idiom) |

What differs: on island phones SpringBoard's clock sits 2 px left and 1 px
lower and its Wi-Fi and battery glyphs are slightly larger (SpringBoard's own
style attributes; the clock's pixels are identical once shifted). The SE's
battery is the outlined one (the legacy layout has no solid style). SpringBoard's
iPadOS 27 status bar has another layout: "9:41 AM", the date and the app's name
in larger type. Below the bar the differences are the ones listed above
(the tab bar's glass, the capsule edges).

The device context now sends the idiom key as SpringBoard does (0 on iPhones
and iPads alike, measured in the Simulator): 1 made UIKit run iPad apps with
the phone idiom. Home-indicator iPads get SpringBoard's 20 pt bottom safe
area and home-affordance allowance.

### Rendering cost (QuartzCore's compositor on the CPU)

On a quiet c8g.4xlarge (Graviton4, 16 vCPU; `lab up graviton --clean`),
SandboxDemo at 1206×2622 (iPhone 18 Pro), `scripts/lab/render_bench.py`
([evidence/lab/2026-11-30-render-graviton.md](../evidence/lab/2026-11-30-render-graviton.md)):

| | Before (b4a5bd8) | Bands, status bar (89823b4) | With main's workqueue (merged) | Bar |
|---|---|---|---|---|
| Full-screen 3× frame, median / p99 | 15.3 / 15.5 ms | 7.8 / 8.0 ms | 5.3 / 6.1 ms | under 8 ms |
| Full-screen animation | 60.7 fps, 1 core | 60.1 fps, 3.5 cores | 60.1 fps, interval p99 17.5 ms, 3.6 cores | ≥ 60 fps |
| Small animation | 59.7 fps, 4.4% | 60.0 fps, 3.2% | 60.0 fps, 17% (main's update cycle) | ≥ 60 fps |
| Tap → changed frame, N=1, p50 / p99 | 12.9 / 18.8 ms | 4.3 / 5.3 ms | 4.5 / 7.7 ms (160 taps) | p99 < 16 ms |
| Same, N=16 at once | 11.2 / 18.9 ms | 4.5 / 9.5 ms | 4.6 / 7.2 ms | p99 < 16 ms |
| First tap after launch (cold UIKit paths) | 18–22 ms | 19–24 ms | 12–14 ms | |

Taps hit an idle app at a random phase of the frame grid. Frames are
byte-identical to the old renderer (first frame and after a tap, both apps).

What changed:
- **Bands.** Sable answers `BSDTHREAD_CTL_QOS_MAX_PARALLELISM` with 1 (see
  darwin/thread.rs), so the `dispatch_apply` in CA's software rasterizer
  (`scan_convert`) runs serially. Band 0's CARenderer builds the frame's
  `CA::Render::Update`; only one may exist at a time, since it threads the
  render tree's shared layer nodes into a list through the nodes. Up to
  `SABLE_RENDER_BANDS` (default 8, at most `hw.activecpu`) software
  renderers render that update, which `CA::OGL::Renderer::render` takes as
  const, into their own rows of the changed region on their own threads.
  Each band's OGL context bounds (`+0x288`) are its rows, which is what makes
  the rasterizer clip. There is a band per 256K changed pixels, so small
  changes stay on one thread.
- **Cost.** Offscreen passes (SandboxDemo's shadow masks and blurs) are built
  whole in every band. Since the workqueue answers `QOS_MAX_PARALLELISM`
  with the phone's CPU budget (`SABLE_CPUS`; sabled's `SABLE_PHONE_CPUS`,
  default 1), CA's own `dispatch_apply` fans the scanlines out by itself, and
  at the same budget that beats bands. Full 3× frame, p50 / p99, CPU, with
  `render_bench.py --cpus N` (SABLE_CPUS=N and taskset to N cores):

  | CPUs per phone | 1 band (CA's fan-out) | bands = CPUs |
  |---|---|---|
  | 1 | 15.3 / 15.6 ms, 96% | |
  | 2 | 10.3 / 10.8 ms, 116% | 12.1 / 14.0 ms, 145% |
  | 3 | 8.3 / 8.9 ms, 125% | 10.6 / 11.7 ms, 187% |
  | 4 | 7.2 / 7.6 ms, 132% | 9.6 / 10.8 ms, 228% |

  So the default is 1 band; `SABLE_RENDER_BANDS=N` adds bands, which only
  help with spare cores outside the phone's budget (16 unbudgeted cores: 4
  bands 5.2 ms at 357% against 1 band 6.9 ms at 277%). A full 3× frame under
  8 ms needs 4 CPUs per phone; at the default 1 CPU it is 15.3 ms, still a
  frame per 60 Hz refresh.
- **Frame grid.** Frames are scheduled on vsync slots instead of one period
  after the last frame. Input that arrived after the last frame is answered
  at once when that frame is 4 ms old, as a variable-refresh display would.

The earlier numbers from the shared Mac:

SandboxDemo at 1206×2622 on the shared Mac, frame ring, timed under
`~/.sable-bench.lock` (load average 25–100 during these runs). Commit
6659763.

| Workload | Render per frame (median / p99) | Presented fps | CPU |
|---|---|---|---|
| "+" button taps (dirty 252×174 px) | 1.2 / 5.1 ms (`renderInContext:`: 23.7 ms) | follows the taps | |
| Small compositor animation | 0.4 / 1.7 ms | 52 | 11% of a core |
| Full-screen opacity animation at 3× | 14–16 / 47–55 ms | 33–34 | |
| Same at 2× (804×1748) | 8.8 ms | | |
| Same at 1× (402×874) | 4.4 ms | | |

Pixels against the Simulator, with this renderer:

| App | Region | Identical | Mean abs diff |
|---|---|---|---|
| UIKitTemplate | below the status bar | 100% | 0 |
| SandboxDemo | content | 99.78% | 0.035/255 (`renderInContext:`: 99.71%) |
| SandboxDemo | tab bar rows 2373..2622 | 24.8% (within 8: 90.8%) | 17.4/255 (`renderInContext:`: 37.6/255) |

In the tab bar, the selected-item glass lens is drawn but the glass platter
and the tab items are not yet. (The status bar is drawn since; see "The
status bar". The platter and items came with the glass fallback, 0de494d.)

Floating glass buttons (SwiftUI's glass button style, toolbar buttons in a
floating bar: Hackers' settings and search buttons) are a glass
`CABackdropLayer` over one `CASDFElementLayer` of its own size that is not
match-animated to another layer. The glass fallback gives that backdrop the
same light fill, hairline border and shadow as a glass shape; before, only
the icon was drawn. Hackers on iPhone 18 Pro against the Simulator (56 pt
squares around each button; the search button sits over list rows the
Simulator loaded and the box did not): settings mean abs diff 2.66 → 2.37/255,
search 13.2 → 12.3/255.

Known issue found while measuring: tapping a tab in SandboxDemo under Sable
sends UIKit's update sequence into a layout loop on the main thread. It never
sleeps or presents again. This happens with both renderers.

### Against the bar (docs/bar.md)

Measured with commit 99b8c38 on the shared Mac (load average 250–660 during
these runs, mostly other work). Times are upper bounds. Cold means the VM's
page cache was dropped first.

| Target | Bar | Measured | Status |
|---|---|---|---|
| Cold start to first frame | < 1 s | UIKitTemplate 2.86 s, SandboxDemo 1.41 s | not met |
| Warm launch | < 300 ms | SandboxDemo 0.58 s, UIKitTemplate 1.19 s (best runs 0.39–0.5 s) | not met |
| Frame rate under continuous input | ≥ 60 fps | not measured: no drag input yet. A changed 3× frame renders in 21–23 ms, which caps it near 45 fps on one core | not met |
| Tap → changed frame, p99 | < 16 ms | N=1: p50 46 ms, p99 143 ms; N=8: p50 53 ms, p99 1.39 s | not met |
| Private memory per instance | < 100 MB | USS 49–51 MB (PSS 75 MB at N=8) | met |
| Pixels vs the real Simulator | small, explained | 99.71% identical in the content area, 100% for UIKitTemplate; differences explained above | met |

Where launch time goes, warm: dyld_sim mapping and binding about 0.3–0.8 s,
then `UIApplicationMain` about 0.05–0.1 s, scene creation 0.07–0.2 s, and
the first render 0.02–0.13 s. Before the CADisplay fix, 5 s of every launch
was QuartzCore polling for a render server that isn't there.

## Launch and the fork server

### Where launch time went

Profiled with `SABLE_TIMING` and `SABLE_PROFILE` (1 kHz samples of every
thread's CPU, with guest stacks), SandboxDemo, before this work (commit
155f9ad, 6–9 s to the first frame):

- About 5 s were not CPU at all: QuartzCore's `query_displays` polled
  `usleep(500000)` for up to 5 s for a CARenderServer that Sable does not
  run, because `CA::Render::Server::is_denied` asks
  `sandbox_check(mach-lookup, "com.apple.CARenderServer")` and got ENOSYS.
  Sable now answers that check: denied exactly when its bootstrap port does
  not provide the service, so the lookup would fail anyway. (The agent also
  answers `+[CADisplay displays]` at once since 99b8c38.)
- dyld_sim took about half the CPU of a launch (0.3–1.4 s): every cache
  dylib gets a `JustInTimeLoader`, and each dependency lookup
  (`loadDependents` → `getLoader` → `matchesPath` → `installName`)
  re-parses the Mach-O header of every image already loaded, so the cost
  grows with the square of the ~560 images a SwiftUI app loads. This is
  the runtime's own behaviour: on the real Simulator on this Mac
  `DYLD_PRINT_LOADERS=all` shows JustInTimeLoaders for all 1,237 images too.
- Sable's own calls were about 15%: `stat`/`open`/`openat` of the runtime
  root, which on this Mac is a virtio-fs mount of macOS files (about 170 µs
  a `stat`; dyld stats ~560 path variants, each once), and `vm_allocate`/
  `vm_protect`.
- Initializers (libSystem, libobjc, Swift, Foundation, UIKit, SwiftUI, the
  agent) took 20–130 ms. From `main` to the first frame:
  `UIApplicationMain`, the scene, the SwiftUI graph, Swift conformance scans
  (`swift_conformsToProtocol`, about a quarter of it), AttributeGraph
  layout, feature-flag and os_log preference plists read from disk, and
  the 3× render.

### The fork server

`sable sim --zygote DIR ...` (darwin/zygote.rs) launches through a
template: a process that ran the app through dyld_sim to
`notifyMonitorOfDyldBeforeInitializers` and parked there, listening on
`DIR/KEY.sock`. Each launch is a `fork` of it, so dyld's mapping and
binding of the whole dependency closure, the shared-cache mappings and
the TPIDRRO rewrites are done once and shared copy-on-write. The child runs
the initializers and `main` itself. The first launch with a new key builds
the template (detached, log in `DIR/KEY.log`) and is then forked like any
other. The key hashes everything that can change the process before the
fork: the `sable` binary, the runtime root, the app and agent paths and
their size and mtime, `--device-type`, and the `SIMCTL_CHILD_*` and
`SABLE_SIM_*` environment. The `sable sim` the caller runs stays as the
child's proxy: it passes its stdin/stdout/stderr and working directory,
forwards SIGINT/SIGTERM/SIGHUP, and exits with the child's status. The
child exits when the proxy goes away. `SABLE_ZYGOTE_PIDFILE` names the
child for measurement.

The data container is per launch, not per template: a template reserves
room after HOME, CFFIXED_USER_HOME, TMPDIR and the shared-resources
variables in the guest environment, and each child writes its own there (and
sets its own SABLE_SIM_HOME); before the initializers these are only bytes
on the stack. So launches on different phones of the same app, runtime and
device type share a template. A template exits after `SABLE_ZYGOTE_IDLE`
seconds without a launch (default 30 minutes) and writes `KEY.pid` and
`KEY.used` next to its socket; each client stops the least recently used
templates beyond `SABLE_ZYGOTE_MAX_MB` of private dirty memory (default 512;
a parked template holds about 1 MB). `--zygote-prewarm` builds a template
without launching.

**sabled uses it by default** (`SABLE_ZYGOTE=0` turns it off): every
real-runtime launch (`sable run`, MCP `launch_app` and `build_and_run`, the
HTTP API) runs `sable sim --zygote $SABLE_HOME/zygote` (a short directory
under /tmp when SABLE_HOME is too long for a Unix socket path), installing
an app builds its template in the background with the launch's own settings,
and the instance reports and measures the forked app's pid. Apps run from
one shared copy per build, `$SABLE_HOME/bundles/<hash>/NAME.app` (the hash
covers every file's path and size and the executable and Info.plist bytes):
the executable's path is part of a template's key, and each phone's own
copy would otherwise get its own template. The bundle is read-only to the
app, as on iOS. For the sandbox's template layer sabled sets
`SABLE_SANDBOX_LAUNCH_ROOT` to `$SABLE_HOME/devices` and its own ring
directory under /dev/shm, not all of SABLE_HOME (the token, the runtimes and
the installed apps stay out of a template's reach). A launch that replaces a
running app ends it with SIGKILL, as iOS does when it relaunches an app, and
sabled learns of the exit from `waitid`: the guest's own SIGTERM path and a
25 ms exit poll had added about 8–20 ms to every relaunch. `terminate_app`
still sends SIGTERM and waits up to 2 s.

Why a template per app, and why before the initializers:

- dyld_sim ties a process to its main executable (image 0,
  `@executable_path` rpaths, `NSBundle.mainBundle`, `_NSGetExecutablePath`)
  and refuses to dlopen another MH_EXECUTE, so an app-independent template
  would have to fake the app's identity. A per-app template runs the real
  app's own launch.
- At that point the process has one thread, no host service threads (the
  kqueue and timer threads start later), and no open files, so `fork`
  copies all of it. The template checks this and refuses to serve
  otherwise.
- Forking at `main` instead (`SABLE_ZYGOTE_FORK_AT=main`) would also
  share the initializers' work: 21 ms on Graviton (20–130 ms on the loaded
  developer Mac) and about 1 MB per instance.
  But every child then continued the template's seeded RNG: `arc4random`
  and `NSUUID` returned the same values in every launch. Darwin reseeds a
  forked child only through atfork handlers, which a guest that does not
  know it forked never runs, and running all of them is not an option
  (CoreFoundation's deliberately makes CF unusable after fork). Before the
  initializers, each child seeds its own.

What fork changes, and what the child does about it:

| what | handled |
|---|---|
| threads | only the forking thread survives; there is only one at the fork point. The child resets Sable's thread table to it (its new Linux tid) and re-arms its profiling timer |
| pid | Linux gives the child a new pid; libsystem_kernel's cached `__current_pid` is cleared (Darwin's fork-child path does the same), so `getpid`, NSProcessInfo and libxpc's audit-token check agree |
| per-launch options | stdio, cwd, `--frame-ring`/`--frame-notify`/`--frames`/`--input`, `SABLE_EXIT_AFTER`, `SABLE_TIMING`/`SABLE_PROFILE` come from the launch, not the template |
| agent launch clock | `SABLE_T0_US` is rewritten in place in the guest's environment strings |
| Mach ports, kqueues, address-space records, TPIDRRO rewrites | process memory, copied by fork; nothing refers to another process |
| `apple[]` entropy (`ptr_munge`, `stack_guard`, `malloc_entropy`) | shared with the template: chosen when it started |
| an unprivileged container | `fork` and Unix sockets only; no ptrace, CRIU or CAP_SYS_ADMIN |

Snapshot and restore (CRIU-style, or Sable serialising its memory map and
kernel tables) was not built: `fork` from a parked template already shares
every initialised page copy-on-write without copying anything, costs 2–10
ms here, and needs no privileges.

`tests/zygote.rs` (run by `scripts/real-runtime.sh`): the Foundation
fixtures print what the real Simulator printed, both on the launch that
builds the template and on one forked from it. Forked launches have
distinct pids (`getpid` = NSProcessInfo), random numbers and UUIDs; they get
their own arguments and exit status, and libdispatch works. UIKitTemplate
and SandboxDemo render byte-identical first frames with and without the
fork server.

### Cold start from disk: prefetch

With the page cache cold (`--drop-caches`), a launch faulted the shared
cache and the runtime's files in one page at a time, each a disk round
trip: 3.0 s (UIKitTemplate) and 4.05 s (SandboxDemo) on EBS gp3, though a
launch touches only about 400 MB. Now the first launch of an app records,
at its first frame, the file ranges present in its own page tables
(`/proc/self/pagemap` over Sable's file mappings; not `mincore`, which also
counts what other processes cached) and the files it opened, in
`SABLE_SIM_CACHE/prefetch-*.txt`. Later launches read the parts of those
ranges that are not already cached, with `pread` from 8 host threads, as
soon as `sable sim` starts (darwin/prefetch.rs). Parallel reads run at the
disk's rate: 416 MB in 0.29 s, against 2.1 s from one thread;
`POSIX_FADV_WILLNEED` was no faster than one thread. `SABLE_SIM_PREFETCH=0`
turns it off.

What made the difference after that, SandboxDemo cold on Graviton (none
4.03 s, ranges in file order 1.03 s):

- Order: the recording launch also snapshots its pages every 25 ms while
  dyld runs and at `main`, and the list is written phase by phase, so the
  readers fetch what dyld needs first (0.94 s).
- File-system metadata: dropping the page cache drops dentries and inodes
  too, and dyld looks up about 560 path variants in about 450 directories,
  each a disk round trip. The list now holds those directories; later
  launches list them and stat their entries from the 8 threads first
  (0.71 s).
- Nothing when warm: if the list's first ranges are resident, a launch
  reads nothing (checking every range cost tens of ms with many launches at
  once).
- A template reads in a helper process (the page cache is the same), so it
  forks as soon as dyld is done. A launch that built the TPIDRRO rewrite
  index (it read the whole cache text) records nothing; nor do children of a
  template that did, and children of a recording template stop recording,
  without freeing what they inherited, once the list exists.

The other thing a cold first launch used to read whole is the cache text.
Sable rewrites `mrs` of the thread registers (TPIDRRO_EL0, TPIDR_EL0) in
every executable mapping and caches where they are per mapping. The first
launch with a new cache directory had to read all 1.6 GB of text to find
them: 8.5 s from EBS. `sable runtime import` now runs `sable sim
--index-patches`, which reads only the cache's executable mappings (from the
dyld cache header) in 64 MB pieces on all CPUs and writes one list of file
offsets per cache file (`patch-KEY.idx`). From EBS that takes 3.2 s; with the
files in the page cache, 0.2 s. A launch takes the offsets in its mapping's
range from that list. The 2 GB iOS 27.2 cache holds exactly one such
instruction.

### Launch fixes found on the lab

- QuartzCore's 5 s render-server poll (above), and libsystem_trace: with no
  logd or diagnosticd, it built an XPC pipe and looked up diagnosticd on
  every log message (about 430 failed lookups per launch). `csops`
  (`CS_OPS_ENTITLEMENTS_BLOB`) now returns one entitlement,
  `com.apple.private.disable-log-mach-ports`, which describes Sable as it
  is. NSLog still writes to stderr.
- Every protection change walked every region below its end address in
  Sable's map; it now walks only the regions it overlaps.

### Density fixes found on the lab

Under load on Graviton, 1–3 of 32 copies crashed or hung, and private memory
grew to about 198 MB per copy. Neither came from the fork server; plain
launches did the same.

- libdispatch's "Invalid wlh state" trap
  (`_dispatch_root_queue_drain_deferred_wlh`): Sable applied every workloop
  change. XNU (`filt_wlupdate`) first rereads the queue state word at
  `ext[ADDR]` and refuses the change if `(state & ext[MASK]) !=
  (ext[VALUE] & ext[MASK])` (ESTALE, or silently with
  `NOTE_WL_IGNORE_ESTALE`). Sable does the same now, except for wakes: a
  wake is never dropped.
- Hangs before the scene, with the main thread in `dispatch_async_and_wait`
  or `dispatch_sync`: a wake that arrived before its wait was dropped, and
  a workloop's servicer that blocked in a sync wait on one of its own
  queues kept the workloop from being serviced by anyone else. Wakes are
  now kept until their wait consumes them, and servicing is tracked per
  thread and handed on when the servicer waits.
- Memory: glibc's sliding mmap threshold moved the 12.6 MB per-frame copies
  into per-thread arenas, where each render thread kept one. `sable sim`
  now sets a fixed 4 MB threshold. And every mk_timer arm runs on a new host
  thread (60 a second while a display link ticks), each of which left its
  2 MiB alternate signal stack mapped; the stack is now unmapped when its
  thread ends.

### Measured on the lab (Graviton)

`scripts/launch-bench.py` and `scripts/density-bench.py` on a quiet
c8g.4xlarge (Graviton4, 16 vCPU, 32 GB, EBS gp3), iPhone 18 Pro, agent
from main (compositor renderer). The raw numbers and method are in
[evidence/lab/2026-11-30-zygote-graviton.md](../evidence/lab/2026-11-30-zygote-graviton.md).
Before is main at c7f9b60, from lab's report on the same instance type.

| launch to first frame, median of 7 | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| before: cold (page cache dropped) | 3.145 s | 4.292 s | < 1 s |
| before: warm (runtime in the page cache) | 0.427 s | 0.73 s | < 300 ms |
| plain, page cache dropped | 0.747 s | 1.010 s | < 1 s |
| through the fork server, no template, page cache dropped | 0.754 s | 1.014 s | < 1 s |
| plain, runtime in the page cache | 0.369 s | 0.592 s | |
| warm: forked from a parked template | 0.097 s | 0.273 s | < 300 ms |

Runs were steady: every row's spread is within ±2%. `fork` itself takes
about 1 ms for a SandboxDemo template.

SandboxDemo, N copies launched together, memory after 10 s idle:

| N | launched | launch median, plain / fork server | USS per copy, plain / fork server | PSS per copy, plain / fork server | PSS total, plain / fork server |
|---|---|---|---|---|---|
| 1 | 1 / 1 | 0.83 / 0.28 s | 392.3 / 342.4 MB | 392.4 / 364.8 MB | 392 / 392 MB |
| 2 | 2 / 2 | 0.59 / 0.28 s | 45.2 / 44.7 MB | 218.7 / 207.2 MB | 438 / 434 MB |
| 8 | 8 / 8 | 0.63 / 0.30 s | 44.4 / 42.1 MB | 88.0 / 84.9 MB | 705 / 690 MB |
| 32 | 32 / 32 | 1.29 / 0.78 s | 44.4 / 42.1 MB | 55.3 / 52.9 MB | 1772 / 1700 MB |

The fork-server totals include the template (5 MB USS). At N=1 every
framework page the copy maps counts as private: that is what lab's Mac
report showed as 376 MB "per instance" when only one of two copies had
launched. Before the density fixes the same box measured 198 MB USS per copy
at N=8 and N=32.

Of the ~42 MB private to a forked SandboxDemo copy, 24 MB is the agent's
two full-screen 3× buffers (`sable_pixels`, and `sable_last`, the previous
frame kept to skip unchanged ones; a hash would do and would save 12 MB).
The rest is the app's own heap after launch and 4.5 MB of the shared
cache's `__DATA` that it dirties.

Later, on a clean Graviton (no macOS files, Sable's own libsystem; sable-zygote
at 7bea54a; [evidence/lab/2026-11-30-zygote-sabled-graviton.md](../evidence/lab/2026-11-30-zygote-sabled-graviton.md)),
with the phase-ordered and directory prefetch:

| launch to first frame, median of 7 | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| plain, page cache dropped | 0.488 s | 0.712 s | < 1 s |
| through the fork server, no template, page cache dropped | 0.622 s | 0.815 s | < 1 s |
| plain, runtime in the page cache | 0.378 s | 0.600 s | |
| warm: forked from a parked template | 0.099 s | 0.269 s | < 300 ms |
| MCP `launch_app` through sabled (default fork server), with its screenshot | 0.151 s | 0.303 s | |
| MCP `launch_app` through sabled, `SABLE_ZYGOTE=0` | 0.401 s | 0.628 s | |

Through sabled, 16 phones launching SandboxDemo over MCP at once all came up
(median 0.46 s with the fork server, 0.89 s without) at 42.3 MB USS per app
(44.2 MB without), from one template holding 0.9 MB of private dirty memory.

On main after the merges (91e155c, so security's sandbox on, Sable's own
libsystem) with the import-time index and the relaunch changes (ac1083d), on a
clean c8g.4xlarge; `SABLE_TRAP=direct` is the direct entry of
[sandboxing.md](sandboxing.md) 7.6
([evidence/lab/2026-11-30-zygote-main-graviton.md](../evidence/lab/2026-11-30-zygote-main-graviton.md)):

| launch to first frame | UIKitTemplate | SandboxDemo | bar |
|---|---|---|---|
| plain, page cache dropped (signal / direct) | 0.473 / 0.458 s | 0.701 / 0.670 s | < 1 s |
| warm: forked from a parked template (signal / direct) | 0.091 / 0.075 s | 0.261 / 0.238 s | < 300 ms |
| MCP `launch_app` through sabled, with its screenshot (signal / direct) | 0.098 / 0.086 s | 0.271 / 0.250 s | < 300 ms |
| first `sable run` on a new SABLE_HOME (signal / direct) | 0.406 / 0.355 s | 0.606 / 0.579 s | |

Density through sabled (every phone animating at 60 Hz and tapped twice a
second; `scripts/lab/sabled_density.py`): a c8g.4xlarge holds 40 SandboxDemo
phones at 60 fps (48 with the direct entry) and a c8g.16xlarge 128 (both
entries), every phone up, at 39–40 MB USS each. The bigger box holds fewer
phones per vCPU and is not CPU-bound at its limit (about 30% of its time in
the kernel); details in the evidence file.

Later on the same day
([evidence/lab/2026-11-30-zygote-launch-density-4xlarge.md](../evidence/lab/2026-11-30-zygote-launch-density-4xlarge.md)):

- **Swift's conformance scan.** dyld_sim reported the shared cache as
  overridden, because Sable's own libsystem images take paths the iOS 27
  cache lists. libswiftCore then scanned all 118,699 cache conformance
  records on every lookup it had not cached. Sable now makes
  `dyld_shared_cache_some_image_overridden` answer 0 before the
  initializers (darwin/cacheopt.rs): a warm SandboxDemo fork takes 0.222 s,
  down from 0.260 s.
- **Frame copies.** Writing frames into the /dev/shm ring with pwrite was
  15.5% of a busy host's CPU. The ring is now mapped and copied into, with 2
  slots instead of 4. A c8g.4xlarge holds 52 animating SandboxDemo phones
  at 60 fps (48 before), with tap→frame p99 27 ms at N=48.

Against the bar: warm launch is met (0.091 s and 0.261 s forked; 0.271 s for
SandboxDemo through MCP with its screenshot, 0.250 s with the direct entry).
Cold start from a dropped page cache is met with margin (0.47 s and 0.70 s
plain; 0.60 s and 0.80 s when the launch also builds the template). Private
memory per instance (< 100 MB) is met.

Still slow: SwiftUI's launch after `main` (Swift's conformance scan, about a
quarter of a warm launch's CPU, the same on the real Simulator;
AttributeGraph layout; QuartzCore's CPU rasterizer), and on a cold start
dyld_sim's own O(N²) loader lookups, which only a template amortises.

In the Linux VM on the lab's EC2 Mac host (Apple M4, 8 vCPU), the same
build: cold from a dropped page cache 0.36 s (UIKitTemplate) and 0.50 s
(SandboxDemo), warm through the fork server 0.045 s and 0.117 s, and every
SandboxDemo copy up at N=1, 2, 8 and 16 with 42–52 MB USS each (lab's
earlier "1 of 2 launched, 377 MB" there was the crash fixed above and the
survivor's N=1 figure). Details in the same evidence file.

The earlier numbers from the shared developer Mac (load average 30–660)
are superseded by these.

## Runtime versions

Tested: iOS 26.5, 27.0, 27.1 and 27.2, including the two device-specific
iPhone Duo runtimes ([support-matrix.md](support-matrix.md#runtime-versions)).
Behaviour that differs between them is chosen by detection or probes, never
by build ID:

| Difference | iOS 27 | iOS 26 | How Sable handles it |
|---|---|---|---|
| dyld shared cache | in the runtime root, `System/Library/Caches/com.apple.dyld` | none shipped; CoreSimulator builds it on the Mac at first boot, under `/Library/Developer/CoreSimulator/Caches/dyld/<macOS build>/<runtime id>.<build>/` | `loader::shared_cache_dir` uses the runtime's own cache, else `SABLE_SIM_DYLD_CACHE`, else refuses with that path. `sable runtime import` finds the Mac's cache or takes `--dyld-cache DIR`, and launches pass it on |
| cache image records | mtime and inode are 0 | each dylib's mtime and inode; dyld_sim uses the cached copy only if `stat` matches | `dyldcache.rs` reads the records, and the host-dyld `stat` helper reports the recorded identity for runtime dylibs. A bind-mounted or copied runtime keeps mtimes but not inodes; without this, dyld_sim loads CoreFoundation from disk, and Foundation then recurses until the stack overflows |
| BKSDisplay `GetMainScreenInfo` MIG routine | 6001013 | 6001012 | the agent reads the number from the app's own client stub (the reply-id check `request + 100`) and hands it to Sable (agent call 4) |
| `FBSDisplayIdentity` initializer | `...secure:alwaysConnected:root:` | `...secure:root:` | the agent uses whichever the class responds to |
| `FBSDisplayConfiguration` initializer | has `pixelDensity:` | no `pixelDensity:` | same |
| `+[CADisplayLink _displayLinkWithDisplay:target:selector:skipsOverrides:]` | present | absent | already optional |
| async XPC replies | | libdispatch finds the reply bookkeeping in the receive trailer's context (`MACH_RCV_TRAILER_CTX`) | Sable's trailers now carry the receiving port's context (correct for every version) |
| `host_statistics` (MIG 216) | not called | called once | unimplemented; the app carries on |

No difference showed up in these runs in the dyld_sim `SyscallHelpers`
table (version 18 serves all of them), BSD and Mach trap numbers, the
commpage, kqueue and workloops, libxpc's launchd pipe protocol, or the scene
and QuartzCore APIs the agent uses: no new unimplemented call appeared except
`host_statistics`. A one-off check of every selector the agent names against
each runtime's classes (run inside each real Simulator) found only the three
missing on iOS 26 listed above.

Tools: `scripts/version-matrix.sh --device UDID OUT` runs one row (milestone 1,
both apps on the real Simulator and under Sable, per-pixel diffs);
`scripts/sim-app-run.py` runs one app under `sable sim` with a tap and keeps
the frames; `scripts/sim-symbolize.py` finds a Mac-built cache by itself.

## Not verified

- Runtimes iOS 26.5 to 27.2 only ("Runtime versions"); only OrbStack's Linux 7.0 arm64 VM on
  an M3 Max. Nothing ran on Graviton or any non-Apple host. Whether to run
  Apple's runtime on non-Apple servers is a licensing decision, not made here.
- The real-Simulator side of the input comparison injects the touch inside
  the app (the same `_enqueueHIDEvent:` path), not through Simulator.app's
  window: there is no `simctl` tap.
- Only touches (began/ended at one point); no moves, multi-touch, keyboard
  or scrolling yet.
- System UI from SpringBoard other than the status bar (alerts, the home
  indicator in the live view) is not drawn; glass and backdrop materials are
  not rendered fully.
- Launch and CPU numbers come from a heavily loaded shared Mac; they were
  not repeated on a quiet machine or on Graviton.
- Runtime versions: `sable sim` reads `SystemVersion.plist` and refuses
  versions outside the tested set (26.5, 27.0, 27.1, 27.2) unless
  `SABLE_ALLOW_UNTESTED_RUNTIME=1` is set. iOS 17, 18, 26.0–26.4 and the 27.3
  betas were not run.
- The interpreter and JIT engines do not run simulator binaries; `sable sim`
  is native only.
