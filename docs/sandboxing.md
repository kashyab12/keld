# Sandboxing untrusted iOS apps on Linux servers

A survey of isolation technology as of late November 2026, and what Sable
should use to run customers' iOS apps at scale. Facts carry a link to a
primary source. **UNVERIFIED** marks anything we could not confirm from one.
"Measured here" marks numbers from our own runs, with their conditions.

## The three-minute version

**The problem.** A Sable app is one Linux process. Its ARM code runs natively,
in the same address space as Sable's Darwin personality. Every Darwin syscall
traps into Sable through seccomp's SIGSYS. Sable's filter lets any syscall
through if it comes from Sable's own code, glibc or the vDSO
(`modules/sable/src/darwin/trap.rs`). A hostile app can therefore jump into
glibc's `syscall` function and reach the whole Linux syscall interface as
Sable's user. It can also read and rewrite Sable's own memory. Today the only
real boundary is whatever surrounds the process: a container, a VM or a whole
machine.

**What the industry does.** Nobody serious runs untrusted native code with only
a shared kernel and Docker's default runtime between tenants. Linux kernel bugs
reachable from a container are found every year: Google's kernelCTF exists
because of them, and the runc runtime itself had three container-escape CVEs in
November 2025. Platforms add one of two stronger layers:

- **A user-space kernel (gVisor).** The app's syscalls go to a second kernel
  written in Go, which itself makes few host syscalls. It needs no
  virtualisation hardware. Users include Modal (40 million containers a day),
  GKE Sandbox, Cloud Run gen 1, claude.ai's code execution and some OpenAI
  workloads.
- **A microVM per sandbox (Firecracker, Cloud Hypervisor).** The app gets its
  own Linux kernel behind KVM. Firecracker runs Lambda, Fargate, Fly, E2B,
  Vercel Sandbox and CodeSandbox. Fast starts come from restoring memory
  snapshots, not from booting. Cloud Hypervisor takes over when GPUs or richer
  devices are needed (Fly GPUs, Koyeb, Modal's VM runtime, GitHub Agentic
  Workflows).

**What that means for Sable.** We want three things at once: a strong
boundary, sharing of the 2 GB read-only runtime between apps (our density
advantage), and sub-second launch.

- **A microVM per customer on Graviton bare metal** gives the strongest
  boundary. Snapshot restore gives the fast launch. With the runtime on a
  virtio-pmem device mounted with DAX, every VM maps the same host page-cache
  pages, which keeps the runtime shared. Clones of one snapshot also share its
  untouched memory. The catch: KVM on EC2 needs `.metal` instances for arm64,
  because AWS nested virtualisation is Intel-only.
- **gVisor around Sable** works without KVM. Measured here: Sable's
  FirstFrame app ran correctly under gVisor, with Sable's own seccomp trapping
  inside it. The cost is double interposition: every guest trap becomes a
  gVisor trap, then a signal Sable handles, then more gVisor syscalls. On a
  loaded Mac a seccomp trap round trip went from 0.85 µs to about 120 µs, and
  the real runtime did not reach a first frame in two attempts. The second
  attempt ended in an out-of-memory kill that took down the whole Docker VM.
  We need clean EC2 numbers before we trust or reject it.
- **Splitting the guest into its own address space** would make Sable itself
  gVisor-shaped. The guest process would keep a tiny stub and almost no
  syscalls; Sable's kernel would live in another process. It is the only
  option that is strong, runs anywhere and keeps process-level density. It is
  also an engineering project, and it costs a cross-process round trip on every
  Darwin syscall.

**Recommendation.** Use layers:

1. Harden every Sable process now. That means a syscall allowlist after
   launch, Landlock, a user namespace with no network, and cgroup limits. This
   limits damage but is not a tenant boundary.
2. Put the tenant boundary in one Firecracker microVM per customer on Graviton
   metal. Use per-app snapshots for launch and pmem/DAX for the runtime.
3. Use gVisor where KVM is missing, if lab's numbers hold up. Use Firecracker
   Nitro Sandboxes (new in v1.18, runs on ordinary Graviton instances) for
   low-density, high-assurance tenants.
4. Build the split address space as the long-term defence inside the VM. It is
   also the path to multi-tenant density without VMs, once fuzzed and audited.

The benchmark matrix at the end tells lab exactly what to measure to confirm or
overturn this.

---

## 1. What we are defending against

The attacker is a customer who uploads an app built to attack Sable. It may be
any arm64 Mach-O they can build, signed or not. Their goals, in order of harm:

1. Escape to the host and reach other customers' apps, data or credentials.
2. Read or tamper with another app on the same Sable host. That includes
   frames, input, files and the shared runtime.
3. Abuse the host's resources (CPU, memory, network egress) or Apple's runtime
   files.
4. Crash or stall Sable for other users (denial of service).

What a hostile app can do inside today's Sable:

- **Run any native code.** Sable rewrites only two instruction forms, both
  `mrs` reads of thread registers ([real-runtime.md](real-runtime.md)).
- **Reach every Linux syscall.** Sable's filter allows any syscall whose
  instruction pointer lies in a host executable range
  (`darwin/trap.rs`), and guest code can branch into those ranges.
  [native-arm.md](native-arm.md) already says that "native code can branch to
  any executable host address and read any readable host page."
- **Corrupt Sable.** It shares Sable's memory, so it can rewrite Sable's
  state, its frame ring and its input FIFO handling.

So today a hostile app holds roughly the privileges of an unconfined process
with Sable's uid. A boundary has to come from outside the process, or from
moving the guest out of Sable's address space.

**Status (Phase 1 done).** Every engine process now confines itself before
guest code runs. It has a seccomp allowlist by number and argument (that
applies to host code too), Landlock, mseal of the host's code, a user and
network namespace where the host allows one, and cgroup limits.
`tests/sandbox.rs` runs the exploits this section describes and they fail
([security.md](security.md)). A hostile app can still corrupt Sable's own
state for itself; section 7 designs the split that removes that.

## 2. The building blocks

Most of this section is one question: how much of the host kernel can hostile
code reach, and through how much code? Everything else, such as overhead,
density or start time, follows from how a technology answers it.

### 2.1 Shared-kernel processes: namespaces, cgroups, seccomp, Landlock

**Mechanism.** The app is an ordinary Linux process. The kernel limits what it
sees and does through these primitives:

- **Namespaces** give a private view of PIDs, mounts, network, users, IPC and
  UTS.
- **cgroups v2** cap resources. `memory.max` OOM-kills inside the cgroup,
  `memory.high` throttles, and `pids.max` makes fork fail with EAGAIN.
  ([kernel docs](https://docs.kernel.org/admin-guide/cgroup-v2.html))
- **seccomp-bpf** filters syscalls by number, by the register arguments and by
  the calling instruction's address (`struct seccomp_data` has
  `instruction_pointer`;
  [uapi header](https://github.com/torvalds/linux/blob/master/include/uapi/linux/seccomp.h)).
  `SECCOMP_RET_TRAP` raises SIGSYS, which is how Sable traps Darwin calls.
  `SECCOMP_RET_USER_NOTIF` hands the call to a supervisor process.
  ([kernel docs](https://docs.kernel.org/userspace-api/seccomp_filter.html))
- **Landlock** is an unprivileged, stackable access-control LSM:
  ([docs](https://docs.kernel.org/userspace-api/landlock.html),
  [ABI history from source](https://github.com/torvalds/linux/blob/v7.3/security/landlock/syscalls.c))
  - ABI 1 (5.13): filesystem access.
  - ABI 4 (6.7): TCP bind and connect.
  - ABI 5 (6.10): device ioctls.
  - ABI 6 (6.12): scoping of abstract Unix sockets and signals.
  - ABI 7 (6.15): audit.
  - ABI 8 (7.0): thread sync.
  - ABI 9 (7.1): pathname Unix sockets.
  - ABI 10 (7.2): UDP.
  - ABI 11 (7.3): no-new-privs at restrict time.
  - Capability and namespace rules are in 7.4-rc as ABI 12.
- **User namespaces** let an unprivileged process be "root" inside its own
  namespace. That is useful for building sandboxes without privilege.

**Isolation strength.** All of these filter access to *one shared kernel*. The
kernel's own seccomp documentation says plainly that "System call filtering
isn't a sandbox"; it reduces the kernel surface a process can reach
([kernel docs](https://docs.kernel.org/userspace-api/seccomp_filter.html)).
cgroups are resource controls, not a security boundary. The record shows how
much kernel stays reachable:

- **Kernel exploits.** In Google's kernelCTF, 60% of the first 42 exploit
  submissions used io_uring. Google disabled io_uring in ChromeOS and on
  production servers and blocks it for Android apps
  ([Google security blog, 2023](https://security.googleblog.com/2023/06/learnings-from-kctf-vrps-42-linux.html)).
  kernelCTF still pays a fixed reward per new kernel exploit against a
  hardened target built with `CONFIG_IO_URING=n` and `CONFIG_USER_NS=n`
  ([rules](https://google.github.io/security-research/kernelctf/rules.html)).
  Its public exploit directory holds 151 entries
  ([repo](https://github.com/google/security-research/tree/master/pocs/linux/kernelctf)).
- **User namespaces open kernel code to unprivileged users.** Ubuntu cites a
  Google figure that 44% of the exploits it saw required unprivileged user
  namespaces. Since 24.04 the Ubuntu kernel restricts them through AppArmor
  ([Ubuntu](https://ubuntu.com/blog/ubuntu-23-10-restricted-unprivileged-user-namespaces),
  [24.04 notes](https://discourse.ubuntu.com/t/ubuntu-24-04-lts-noble-numbat-release-notes/39890)).
  CVE-2022-0185, a heap overflow in filesystem-context parsing, is reachable
  only through them
  ([CVE](https://cveawg.mitre.org/api/cve/CVE-2022-0185)).
- **Page-cache attacks.** Dirty Pipe (CVE-2022-0847) let any process
  overwrite the page cache of files it could only read
  ([write-up](https://dirtypipe.cm4all.com/)). That matters directly to us:
  our density depends on many apps sharing the page cache of one read-only
  runtime.

**Overhead.** None to speak of. A seccomp filter adds tens of nanoseconds per
syscall, and namespaces and cgroups cost nothing on the fast path. Startup is a
fork and exec. Memory is shared through the page cache with no effort: our 8
SandboxDemo instances used 51 MB USS each and shared the 2 GB runtime
([real-runtime.md](real-runtime.md)).

**Snapshot/restore:** CRIU, outside the kernel. It is fragile with exotic
state, and we have not tried it on Sable. **GPU:** device files passed straight
through, which is weak isolation. **Hardware:** none. **Licence:** kernel, GPL.

### 2.2 runc and Docker: packaging versus boundary

Docker is two things that are easy to conflate:

- **Docker the packaging and tooling**: images, registries, build, and a CLI
  and API. This is excellent, and Sable should keep using it.
- **Docker's default runtime**: containerd, then runc, which applies the
  primitives from 2.1. runc is the part that matters for security, and it can
  be swapped per container with `docker run --runtime=...` for gVisor (`runsc`),
  Kata, or others ([Docker docs](https://docs.docker.com/engine/daemon/alternative-runtimes/)).

Docker's default seccomp profile is an allowlist. Our count of the current
file: 426 syscall names allowed, 359 of them unconditionally, the rest only
with a capability or on some architectures. It blocks io_uring, userfaultfd,
keyctl, bpf and mount, among others
([profile](https://github.com/moby/profiles/blob/main/seccomp/default.json),
[docs](https://docs.docker.com/engine/security/seccomp/), which describe it as
disabling "around 44 system calls out of 300+").

That is a large kernel surface. The runtime itself also has a history of
escapes:

| CVE | What it allowed |
|---|---|
| [CVE-2019-5736](https://cveawg.mitre.org/api/cve/CVE-2019-5736) | Container root could overwrite the host's runc binary through `/proc/self/exe`. |
| [CVE-2022-0492](https://cveawg.mitre.org/api/cve/CVE-2022-0492) | Escape through the cgroup v1 `release_agent`. |
| [CVE-2024-21626 "Leaky Vessels"](https://github.com/opencontainers/runc/security/advisories/GHSA-xr7r-f8xq-vfvv) | A leaked fd put the working directory in the host's mount namespace. |
| [CVE-2025-31133](https://github.com/opencontainers/runc/security/advisories/GHSA-9493-h29p-rfm2), [CVE-2025-52565](https://github.com/opencontainers/runc/security/advisories/GHSA-qw9x-cqr3-wc7r), [CVE-2025-52881](https://github.com/opencontainers/runc/security/advisories/GHSA-cgrx-mc8f-2prm) (all November 2025) | Races and symlinks during container setup let a malicious image write host `/proc` files such as `core_pattern` and `sysrq-trigger`. |

**Why the default runtime is weak for untrusted code.** The boundary is
everything the 359+ allowed syscalls reach in one kernel, plus the runtime's
own setup code. One kernel bug in any of that crosses every tenant on the host
at once. Docker's defaults are tuned for compatibility, so most containers run
unmodified, not for containing hostile code.

**Variants.** Rootless Podman maps container root to an unprivileged host user
([tutorial](https://github.com/containers/podman/blob/main/docs/tutorials/rootless_tutorial.md)).
That reduces what an escape gains, but it still shares the kernel. Sysbox
(Docker-owned, community-supported since 2022) adds user namespaces and
procfs/sysfs virtualisation, and says itself that it is weaker than a VM
([repo](https://github.com/nestybox/sysbox)).

### 2.3 gVisor: a user-space kernel

**Mechanism.** gVisor puts a second kernel between the app and Linux
([architecture](https://gvisor.dev/docs/architecture_guide/intro/)):

- **The Sentry** is a reimplementation of the Linux syscall interface, written
  in Go: memory management, filesystems, the netstack TCP/IP stack, signals,
  futexes and namespaces. The app's syscalls go to the Sentry, never to the
  host.
- **The Sentry's own host access** runs under a tight seccomp filter in its
  own namespaces. It may not exec or create sockets (unless host networking is
  on), and it opens files only through fds it was given
  ([security model](https://gvisor.dev/docs/architecture_guide/security/)).
- **The Gofer** is a more trusted helper. It opens host files and passes the
  fds over. Since 2023, **directfs** donates mount fds to the Sentry, which then
  opens files itself with `openat`/`O_NOFOLLOW`. That made `stat` more than 2×
  faster ([blog](https://gvisor.dev/blog/2023/06/27/directfs/)).
- **The rootfs** gets a writable overlay, backed by memory or a hidden file
  ([filesystem guide](https://gvisor.dev/docs/user_guide/filesystem/)).
- **Packaging.** Since 2026 the release ships the Sentry as a separate
  `gvisor-bin/gvisor_sentry` binary alongside `runsc`
  ([release-20261123.2](https://github.com/google/gvisor/releases/tag/release-20261123.2),
  [install](https://gvisor.dev/docs/user_guide/install/)).
  Measured here: Debian's package was missing one of those helpers, so we used
  the official apt repository.

**How app syscalls reach the Sentry: platforms**
([platform guide](https://gvisor.dev/docs/architecture_guide/platforms/)):

- **systrap** is the default since mid-2023. The app runs in a stub process
  whose seccomp filter turns every syscall into SIGSYS. A handler in the stub
  passes the request to the Sentry through shared memory. On x86-64, gVisor
  also patches `mov`+`syscall` sequences into jumps to a trampoline, which
  removes the signal on later calls. That patching is x86-64 only
  ([systrap blog](https://gvisor.dev/blog/2023/04/28/systrap-release/)), so on
  arm64 every syscall pays the full trap.
- **ptrace** is deprecated.
- **KVM** runs the Sentry as a guest-mode kernel and is best on bare metal. In
  nested VMs, systrap often wins. arm64 KVM support exists in the source
  ([machine_arm64.go](https://github.com/gvisor/gvisor/tree/master/pkg/sentry/platform/kvm));
  its production status is **UNVERIFIED**.

**Isolation strength.** To reach the host kernel, an attacker must first
compromise the Sentry, a memory-safe Go program. From there they reach only the
Sentry's small, enumerated set of host syscalls. Google has deployed it for
untrusted workloads for years. The gVisor site lists Google (GKE Sandbox, Cloud
Run, App Engine), Anthropic ("to contain code execution in claude.ai"), OpenAI
("some higher-risk tasks"), Modal, Cloudflare, Snowflake, DigitalOcean App
Platform, Ant Group, Beam and Northflank
([users](https://gvisor.dev/users/)). In November 2026 Google announced it is
donating gVisor to the CNCF, with Modal, Ant Group and Tines joining as
maintainers ([Modal blog](https://modal.com/blog/modal-gvisor-maintainer)).
Licence: Apache-2.0.

**Compatibility gaps** ([compatibility](https://gvisor.dev/docs/user_guide/compatibility/),
[amd64 table](https://gvisor.dev/docs/user_guide/compatibility/linux/amd64/)):

- **Syscalls:** 295 of 385 amd64 syscalls are implemented fully or partly.
  `userfaultfd` and `perf_event_open` are not implemented. io_uring is partial
  and off by default. `bpf` is limited.
- **Devices:** none except NVIDIA GPUs and TPUs. No KVM inside the sandbox.
- **cgroups inside the sandbox** only account; they do not enforce.
- **seccomp** for sandboxed apps is supported, including `SECCOMP_RET_TRAP`
  and `instruction_pointer`, but without `USER_NOTIF`
  ([seccomp.go](https://github.com/gvisor/gvisor/blob/master/pkg/sentry/kernel/seccomp.go),
  [sys_seccomp.go](https://github.com/gvisor/gvisor/blob/master/pkg/sentry/syscalls/linux/sys_seccomp.go)).
  That is exactly what Sable needs. Measured here: Sable's trap works under
  gVisor.

**Overhead.**

- **CPU-bound code** runs at native speed.
- **Every syscall** is a round trip to the Sentry. The performance guide shows
  networking and small-file VFS work as the weak spots and gives numbers only
  as charts ([performance guide](https://gvisor.dev/docs/architecture_guide/performance/)).
- **Futexes** are implemented in the Sentry
  ([futex.go](https://github.com/gvisor/gvisor/blob/master/pkg/sentry/kernel/futex/futex.go)),
  so every contended lock handoff in the app is a Sentry round trip. App
  threads are goroutines that may not map one-to-one to host threads
  ([resources](https://gvisor.dev/docs/architecture_guide/resources/)).
- **Startup:** Modal reports a sandbox boot in about 25 ms with 12 MB of
  overhead ([Modal](https://modal.com/blog/modal-gvisor-maintainer)). GKE says
  under 100 ms, against about 1–2 s and a fixed 250 mCPU/130 MiB for its
  microVM option
  ([GKE Sandbox](https://docs.cloud.google.com/kubernetes-engine/docs/concepts/sandbox-pods)).

**Memory and page sharing.**

- **Anonymous memory:** all app anonymous memory lives in one Sentry memfd.
- **Host files:** files the Gofer opens "may be... mapped into the associated
  application's address space. This allows the same host memory to be shared
  across multiple sandboxes"
  ([resources](https://gvisor.dev/docs/architecture_guide/resources/)).
  Whether a read-only bind-mounted runtime is shared that way under default
  settings is **UNVERIFIED**, and it decides gVisor's density for Sable. It is
  in the benchmark matrix (W4).

**Snapshot/restore.** `runsc checkpoint` and `runsc restore` save processes,
files and sockets. Restore pages memory in on demand
([guide](https://gvisor.dev/docs/user_guide/checkpoint_restore/)). Modal
restores about 670k containers a day from snapshots
([Modal](https://modal.com/blog/modal-gvisor-maintainer)). The target host must
have the same CPU features.

**GPU.** nvproxy forwards a vetted subset of NVIDIA driver ioctls for CUDA,
Vulkan and NVENC/NVDEC, on a list of supported drivers
([GPU guide](https://gvisor.dev/docs/user_guide/gpu/)). There is no generic DRM
or Mesa device path, so a non-NVIDIA renderer is out.

**Hardware.** x86-64 and arm64, Linux 5.6+. No virtualisation is needed with
systrap, so gVisor runs on any EC2 instance, Graviton included, and inside
other people's containers.

### 2.4 Firecracker

**Mechanism.** A minimal KVM virtual machine monitor in Rust. It was about 50k
lines at publication, against more than 1.4 million for QEMU
([NSDI'20 paper](https://www.usenix.org/system/files/nsdi20-paper-agache.pdf)).
Each microVM runs its own Linux kernel.

- **Devices:** virtio-net, virtio-block, vsock, entropy, balloon (with free
  page reporting), virtio-pmem and memory hotplug through virtio-mem (since
  v1.14), and the MMDS metadata service. PCI transport is opt-in since v1.13,
  with PCI hotplug as a developer preview
  ([README](https://github.com/firecracker-microvm/firecracker),
  [CHANGELOG](https://github.com/firecracker-microvm/firecracker/blob/main/CHANGELOG.md)).
- **Version:** latest release v1.18.0 (November 2026).
- **Jailer:** a chroot, PID and network namespaces, a cgroup, dropped
  privileges, and per-thread seccomp filters. The paper's filter allowed 24
  syscalls and 30 ioctls
  ([jailer](https://github.com/firecracker-microvm/firecracker/blob/main/docs/jailer.md)).

**Isolation strength.** The attacker must break the guest kernel (which is
theirs anyway), then KVM or the small device model, then the jailed and
seccomp-filtered VMM. Each microVM has its own kernel, so a guest-kernel bug
compromises only that VM. AWS runs Lambda and Fargate on it, Lambda at up to
8000 functions per server (paper). Licence: Apache-2.0.

**Overhead** (the CI-enforced
[specification](https://github.com/firecracker-microvm/firecracker/blob/main/SPECIFICATION.md)):

| Metric | Value |
|---|---|
| VMM memory overhead | ≤ 5 MiB |
| InstanceStart to guest `/sbin/init` | ≤ 125 ms |
| VMM start | ~12 ms wall clock |
| Guest CPU | >95% of bare metal |
| Network | ~14.5 Gbps |
| Storage | ~1 GiB/s |
| microVMs created per host | up to 150 per second (paper) |

virtio I/O is the cost: in the paper, 4 kB reads were 49 µs slower than
native. Sable's guest syscalls stay inside the guest kernel, though, so the VM
adds nothing per Darwin trap. Only page faults (two-level page tables, which
hit TLB-heavy work) and I/O cost more.

**No virtio-fs, by design.** Host filesystem sharing was declined as "not a
path we need to take Firecracker on". The reasons given were attack surface and
the complications for restoring one snapshot in many VMs
([issue #1180](https://github.com/firecracker-microvm/firecracker/issues/1180),
[PR #1351](https://github.com/firecracker-microvm/firecracker/pull/1351)). Kata
sets `shared_fs=none` for Firecracker for this reason
([Kata 4.3.0](https://github.com/kata-containers/kata-containers/releases/tag/4.3.0)).

**Page sharing across VMs without virtio-fs.** This is the important part for
our runtime. Three routes:

1. **virtio-pmem + DAX.** The device is "backed by a memory mapped file on the
   host side", and the guest can "directly access the host memory pages". Mount
   it in the guest with `-o dax` (or `rootflags=dax`) and the guest page cache
   is bypassed. `read_only` maps the backing file read-only. On aarch64 a guest
   write then stops the VM, so mount it `ro` too
   ([pmem doc](https://github.com/firecracker-microvm/firecracker/blob/main/docs/pmem.md)).
   With DAX, the guest's `mmap` of the dyld cache maps host page-cache pages
   directly, so N VMs share one copy of the touched runtime. It needs the guest
   kernel options listed in that doc and a DAX-capable filesystem (ext4 or xfs;
   [kernel DAX doc](https://github.com/torvalds/linux/blob/master/Documentation/filesystems/dax.rst)).
   That this gives the same sharing we see with processes is our inference from
   how DAX works; W4 measures it.
2. **Snapshot clones.** Snapshot memory is mapped private and copy-on-write, so
   one snapshot file can back many clones
   ([snapshot support](https://github.com/firecracker-microvm/firecracker/blob/main/docs/snapshotting/snapshot-support.md)).
   Clones of one snapshot share every page they have not written, through the
   host page cache, including the runtime pages already in the snapshotted guest
   page cache.
3. **virtio-block**, read-only. Every VM reads the image into its *own* guest
   page cache, so nothing is shared. Today's harness passes the runtime this way
   ([deploy.md](deploy.md)), and it is the one to avoid.

KSM could merge identical pages after the fact, but it costs CPU and is a known
cross-VM side channel (Kata's templating doc cites CVE-2015-2877;
[Kata](https://github.com/kata-containers/kata-containers/blob/main/docs/how-to/what-is-vm-templating-and-how-do-I-use-it.md)).

**Snapshots.**

- **Full snapshots** are supported on x86-64 and aarch64. Diff snapshots are a
  developer preview.
- **Memory** loads from a file or through a userfaultfd handler, for lazy and
  remote paging.
- **Clones share entropy and tokens.** VMGenID reseeds the guest kernel's RNG
  on Linux 5.18+, but user-space state must be refreshed by us.
- **On aarch64,** snapshots cannot be restored across GIC versions.

This is how E2B, CodeSandbox, Lambda SnapStart and AWS's new Lambda MicroVMs
start in well under a second
([E2B architecture](https://raw.githubusercontent.com/e2b-dev/infra/main/docs/ARCHITECTURE.md),
[SnapStart](https://docs.aws.amazon.com/lambda/latest/dg/snapstart.html),
[Lambda MicroVMs](https://docs.aws.amazon.com/lambda/latest/dg/lambda-microvms-guide.html)).

**GPU.** None. VFIO passthrough is "in active development"
([issue #5679](https://github.com/firecracker-microvm/firecracker/issues/5679)).
This is why Fly runs GPU Machines on Cloud Hypervisor
([Fly blog](https://fly.io/blog/wrong-about-gpu/)).

**Hardware.** KVM is required, which on EC2 means one of:

- **A `.metal` instance.** arm64 options: c7g.metal, c8g.metal-24xl/48xl,
  m8g.metal-24xl/48xl, and Graviton5 m9g.metal-48xl
  ([c8g](https://aws.amazon.com/ec2/instance-types/c8g/),
  [m9g](https://aws.amazon.com/blogs/aws/now-available-amazon-ec2-m9g-and-m9gd-instances-powered-by-new-aws-graviton5-processors/)).
- **Nested virtualisation.** It launched in February 2026 and is Intel-only:
  M7i, C7i, R7i, M8i, C8i, R8i, X8i, I7i and their variants, enabled with
  `CpuOptions NestedVirtualization=enabled`. AWS recommends bare metal for
  latency-sensitive work
  ([AWS docs](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/amazon-ec2-nested-virtualization.html)).
  Graviton is not on the list, so **Sable's arm64 native engine cannot use
  nested KVM on EC2.**

Firecracker is tested on Intel, AMD and Graviton metal, and v1.17 added
Graviton5 ([releases](https://github.com/firecracker-microvm/firecracker/releases)).

### 2.5 Firecracker Nitro Sandboxes (new in v1.18)

Firecracker v1.18 can drive `/dev/nitro_enclaves` instead of `/dev/kvm`. The
Nitro System carves a VM out of the parent EC2 instance, on ordinary
(non-metal) instance types, x86-64 and **Graviton**
([Nitro Sandboxes](https://github.com/firecracker-microvm/firecracker/blob/main/docs/nitro-sandboxes/README.md),
[comparison with KVM](https://github.com/firecracker-microvm/firecracker/blob/main/docs/nitro-sandboxes/comparison-with-kvm.md)).

- **Isolation** is enforced by the Nitro hypervisor, not the parent's kernel.
  In the default confidential mode the parent cannot read the sandbox's memory
  either, and the sandbox can attest. Direct mode gives that up for cheaper I/O.
- **Memory** is donated whole and contiguous at boot. There is no overcommit,
  no balloon, no huge pages, no pmem and no virtio-mem.
- **Not available:** snapshots, pause/resume and dirty-page tracking. Guest
  vCPUs are hardware CPUs that the parent's scheduler does not govern.
- **Limits:** the total vCPUs of all sandboxes on a parent may not exceed 5× the
  parent's vCPUs. There is also a slot budget, which you raise by donating
  128 MiB chunks of memory.

For Sable this is a strong boundary on Graviton without bare metal, at the cost
of density and launch speed:

- every sandbox holds its full memory and its own page-cache copy of the
  runtime pages it touches (a few hundred MB);
- every launch is a cold boot.

It fits high-assurance or regulated tenants, not the high-density tier.
Measured overhead is **UNVERIFIED**; it is in the matrix.

### 2.6 Cloud Hypervisor and Kata Containers

**Cloud Hypervisor** (v55, November 2026; Linux Foundation; Apache-2.0/BSD-3) is
a Rust VMM on KVM or MSHV, x86-64 and aarch64
([repo](https://github.com/cloud-hypervisor/cloud-hypervisor)). Its scope is
general-purpose VMs:

- **Devices:** virtio block, net, pmem, rng, vsock and iommu; vhost-user (fs,
  blk, net); VFIO passthrough
  ([device model](https://github.com/cloud-hypervisor/cloud-hypervisor/blob/main/docs/device_model.md)).
- **Hotplug:** CPU, memory (virtio-mem) and PCI.
- **Migration:** live migration, including postcopy and VFIO devices.
- **Snapshots:** restore modes `copy`, `ondemand` (userfaultfd) and
  `copyonwrite`. In `copyonwrite` mode, VMs restored from one snapshot share
  page cache. It needs a reflink-capable filesystem
  ([snapshot doc](https://github.com/cloud-hypervisor/cloud-hypervisor/blob/main/docs/snapshot_restore.md)).
- **virtio-fs, but no DAX.** Cloud Hypervisor runs virtio-fs through an
  external `virtiofsd`, but its doc says: "Given the DAX feature is not stable
  yet from a daemon standpoint, it is not available in Cloud Hypervisor"
  ([fs.md](https://github.com/cloud-hypervisor/cloud-hypervisor/blob/main/docs/fs.md)).
  Without DAX, virtio-fs reads go into each guest's own page cache, which loses
  the sharing. **So the premise that Cloud Hypervisor's virtio-fs with DAX
  shares the runtime does not hold upstream.** The sharing route on Cloud
  Hypervisor is virtio-pmem with guest DAX, the same as on Firecracker. Its
  extra devices buy GPU passthrough and live migration, not page sharing.
- **Users:** Fly GPU Machines, Koyeb (with Kata), Modal's `runtime="vm"`,
  GitHub Agentic Workflows, Apple Containerization's Linux backend, and (by
  third-party accounts only) Replit (sources in section 3).
- **Boot speed:** about the same as Firecracker in the NSDI'20 comparison.

**Kata Containers** (4.4.0; Rust runtime-rs is the default since 4.0) wraps a
VMM so that each Kubernetes pod or OCI container runs in a VM
([releases](https://github.com/kata-containers/kata-containers/releases/tag/4.0.0),
[hypervisors](https://github.com/kata-containers/kata-containers/blob/main/docs/hypervisors.md)).

- **VMMs:** QEMU, Cloud Hypervisor, Firecracker or Dragonball. QEMU is the path
  for GPUs and confidential computing.
- **VM templating** clones new VMs from a template that shares kernel,
  initramfs and agent memory read-only: 72% less memory across 100 small VMs.
  It cannot be combined with virtio-fs
  ([templating](https://github.com/kata-containers/kata-containers/blob/main/docs/how-to/what-is-vm-templating-and-how-do-I-use-it.md)).
- **Startup:** one independent measurement put Kata at 1.9 s, against 0.38 s
  for Docker ([Edera paper](https://arxiv.org/html/2501.04580v2)).

Kata is the right tool if Sable is deployed as Kubernetes pods. Our own daemon
can drive Firecracker directly with less machinery.

### 2.7 libkrun, crosvm, QEMU microvm

- **libkrun** is a library VMM: link it in, call a function, and a process
  becomes a VM. It runs on KVM and macOS HVF and provides virtio-fs, virtio-gpu
  (Venus and DRM native context), a balloon, and "TSI", which forwards guest
  sockets over vsock so the guest needs no NIC
  ([repo](https://github.com/containers/libkrun)). Apache-2.0. Uses:
  - Podman machine on macOS, the default provider since late 2025
    ([PR](https://github.com/containers/podman/pull/27546));
  - muvm, which Asahi Linux uses to run x86 games through FEX in a 4K-page VM
    ([muvm](https://github.com/AsahiLinux/muvm));
  - the 2026 agent sandboxes microsandbox and BoxLite
    ([microsandbox](https://github.com/microsandbox/microsandbox),
    [BoxLite](https://github.com/boxlite-ai/boxlite)).

  Its README warns that "the VM boundary does not restrict host resources
  exposed through devices". Interesting for Sable for two reasons: it is the
  easiest way to get a GPU into a microVM on Linux, and muvm shows a 4K-page
  guest on a 16K-page host. Sable requires 4 KiB pages
  ([native-arm.md](native-arm.md)), so a 16K/64K-page arm64 host could run
  Sable inside a 4K-page VM.
- **crosvm** is Google's Rust VMM, with each device in its own minijail and
  seccomp sandbox. ChromeOS uses it, and so does Android's Virtualization
  Framework on pKVM ([book](https://crosvm.dev/book/),
  [AVF](https://source.android.com/docs/core/virtualization/architecture)).
  BSD-3. Strong per-device sandboxing, but the ecosystem is smaller than
  Firecracker's for server fleets.
- **QEMU microvm** is an x86 machine type without PCI or ACPI, modelled on
  Firecracker, but still QEMU's codebase
  ([docs](https://www.qemu.org/docs/master/system/i386/microvm.html)). An arm64
  equivalent is **UNVERIFIED**. Not attractive for us.

### 2.8 Newer entrants

- **Microsoft Hyperlight** (v0.19, CNCF sandbox, Apache-2.0) runs functions in
  micro-VMs with *no guest kernel*. The guest is a `no_std` binary that the
  host calls with typed function calls, and memory resets between calls by
  snapshot. Warm calls take about a millisecond
  ([repo](https://github.com/hyperlight-dev/hyperlight),
  [blog](https://opensource.microsoft.com/blog/2025/02/11/hyperlight-creating-a-0-0009-second-micro-vm-execution-time/)).
  That model resembles Sable's own: Sable is the "kernel", so a Hyperlight-style
  guest with Sable outside the VM is conceptually our option A with a VM
  boundary instead of a process boundary. But Hyperlight gives the guest no
  threads or Linux, and an iOS app needs dozens of threads and the full Darwin
  personality, so it does not fit as is. A November 2026 CNCF post describes
  running Linux applications under Hyperlight, which we did not examine
  ([CNCF](https://www.cncf.io/blog/2026/11/09/run-linux-applications-in-hypervisor-isolated-micro-vms-with-hyperlight/)).
- **Edera** runs each container in a Xen "zone" with its own kernel
  ([paper](https://arxiv.org/html/2501.04580v2)). Its PV mode needs no VT-x, so
  it works without nested virtualisation, and it has a KVM backend
  (experimental, [docs](https://docs.edera.dev/technical-overview/architecture/kvm/)).
  Its numbers: CPU within 2.1% of Docker, startup 1.1 s. Its licence is
  **UNVERIFIED** (the product appears commercial), and Xen PV on arm64 is
  **UNVERIFIED**.
- **Apple Containerization** (WWDC 2025, Swift, Apache-2.0) runs one
  lightweight VM per container with sub-second start; its Linux backend uses
  Cloud Hypervisor
  ([repo](https://github.com/apple/containerization),
  [session](https://developer.apple.com/videos/play/wwdc2025/346/)). It
  confirms the direction (Apple chose VM-per-container), but it is a macOS
  developer tool, not a server runtime for us.
- **Unikernels (Unikraft).** About 1 ms of boot on top of the VMM, and images
  around 1 MB ([EuroSys'21](https://arxiv.org/abs/2104.12721)). Unikraft Cloud
  restores snapshots in a few milliseconds
  ([docs](https://unikraft.com/docs/features/scale-to-zero)). A unikernel is
  one address space with no process isolation inside it, so it would need
  Sable ported to it as the "OS". Blaxel tried Unikraft nodes and moved back
  to a full kernel ([Blaxel](https://blaxel.ai/blog/anatomy-of-a-runtime)).
  Not a fit now.
- **WebAssembly and V8 isolates.** Wasm's safety comes from compiling the
  program for a checked virtual machine. Wasm has structured control flow
  only, bounds-checked linear memory and a protected call stack
  ([Wasm security](https://webassembly.org/docs/security/),
  [Wasmtime](https://docs.wasmtime.dev/security.html)). An iOS app is already
  AArch64 machine code: there is no Wasm to check, and recompiling it would
  mean translating ARM64 to Wasm, a slow binary translator with Wasm's 32/64-bit
  memory model. Cloudflare's isolates are fast and dense (thousands per
  process, [how Workers work](https://developers.cloudflare.com/workers/reference/how-workers-works/))
  only because they run JavaScript and Wasm. The idea that carries over is
  *software fault isolation*. Sable's x86 path translates ARM64 code anyway, so
  that translator could insert Wasm-style bounds checks and get in-process
  isolation. Sable's native ARM path cannot.
- **Orchestration layers.** kubernetes-sigs/agent-sandbox (v1.0) adds Sandbox,
  WarmPool and Claim resources, with isolation from gVisor or Kata through
  RuntimeClass ([repo](https://github.com/kubernetes-sigs/agent-sandbox)).
  Tencent's CubeSandbox (April 2026) is a custom rust-vmm VMM claiming starts
  under 60 ms; the source is the author's post, not independently
  **verified** ([post](https://dev.to/jerrylin_0101/cube-sandbox-is-now-open-source-why-we-built-a-fast-and-secure-sandbox-for-ai-agents-d4k)).

### 2.9 Confidential computing as an extra layer

Intel TDX, AMD SEV-SNP and Arm CCA encrypt and integrity-protect a VM's memory
against the *host*: the hypervisor, the host kernel and the operator. They
protect a tenant from the platform, not the platform from a tenant, which is
our primary threat.

- **Overhead:** a 2025 study measured averages of 4% (TDX) and 7% (SEV-SNP),
  with slow boot, bounce-buffered I/O and worst cases far higher
  ([TUM, SIGMETRICS'25](https://dse.in.tum.de/wp-content/uploads/2025/06/CVM-Explained-SIGMETRICS-2025-slide.pdf)).
- **Sharing:** encrypted guest memory cannot be shared, so the runtime-sharing
  routes (DAX, CoW clones, KSM) are gone.
- **EC2:** SEV-SNP only on m6a, c6a and r6a, with limits
  ([AWS](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/sev-snp.html)). We
  found no EC2 TDX offering (**UNVERIFIED** absence). Arm CCA has kernel guest
  support ([kernel](https://docs.kernel.org/arch/arm64/arm-cca.html)) but no
  cloud offering we could find. So confidential computing is x86-only on EC2,
  where Sable's native engine does not run.
- **The arm64 way to get it** is Firecracker Nitro Sandboxes in confidential
  mode (2.5), which brings attestation.

Recommendation: offer confidential mode only as a premium tier for customers
who must keep their app binary and data from us. Do not use it as the tenant
boundary.

### 2.10 Summary table

Strength is relative, for hostile native code. "Shared runtime pages" asks
whether N instances can map one host copy of the 2 GB runtime.

| Technology | Boundary the attacker must cross | Per-syscall cost | Start (published) | Shared runtime pages | Snapshot/clone | GPU | Needs | Production users |
|---|---|---|---|---|---|---|---|---|
| runc + seccomp/Landlock/userns | Shared Linux kernel (hundreds of syscalls) | ~none | ms (fork/exec) | Yes, page cache | CRIU (fragile) | Device passthrough (weak) | Nothing | Everyone, for trusted code |
| Sysbox, rootless Podman | Same kernel, less privilege | ~none | ms | Yes | CRIU | Passthrough | userns | Dev environments |
| gVisor systrap | Go user-space kernel, then a small host-syscall set | One Sentry round trip per syscall; arm64 has no syscall patching | ~25–100 ms | Possible for host-backed files (W4) | runsc checkpoint/restore, lazy restore | NVIDIA via nvproxy | Nothing | GKE Sandbox, Cloud Run gen1, Modal, claude.ai, OpenAI (some) |
| gVisor KVM platform | Same | Lower on bare metal | Same | Same | Same | Same | /dev/kvm (metal) | **UNVERIFIED** on arm64 |
| Firecracker | Own guest kernel, then KVM + small Rust VMM, jailed | None per guest syscall; page-walk and I/O costs | ≤125 ms boot; snapshot restore much faster | Via pmem+DAX or CoW clones; not virtio-blk | Full snapshots, uffd, CoW clones | None yet | KVM: metal on Graviton; nested only Intel | Lambda, Fargate, Fly, E2B, Vercel, CodeSandbox, Blaxel |
| Firecracker Nitro Sandboxes | Nitro hypervisor | None per syscall | Cold boot (UEFI, EIF) | No (no pmem, memory donated) | None | None | Nitro Enclaves-capable instance (Graviton OK) | New (v1.18) |
| Cloud Hypervisor | Own kernel, then KVM + larger Rust VMM | Same as Firecracker | Similar to Firecracker | Via pmem+DAX; virtio-fs without DAX does not share | Snapshot, CoW restore, live migration | VFIO passthrough | KVM | Fly GPUs, Koyeb, Modal VMs, GitHub AW |
| Kata Containers | VM per pod (QEMU/CH/FC/Dragonball) | VM-like | ~1–2 s | Templating; DAX for images | Templates | QEMU+VFIO | KVM | Northflank, Koyeb (vendor posts) |
| libkrun | VM (library VMM) | VM-like | <100 ms (microsandbox, M1) | virtio-fs (DAX **UNVERIFIED**) | microsandbox fork/snapshot | virtio-gpu Venus/native ctx | KVM/HVF | Podman (macOS), Asahi muvm |
| Hyperlight | VM with no guest kernel | Host call per "syscall" | µs–ms | n/a | Snapshot/reset per call | No | KVM/MSHV/WHP | Microsoft; pre-1.0 (users **UNVERIFIED**) |
| Edera | Xen zone (own kernel) | VM-like | ~1.1 s | **UNVERIFIED** | **UNVERIFIED** | Planned | Xen PV (no VT-x) | **UNVERIFIED** |
| Wasm / V8 isolates | Compiler-checked sandbox in-process | Very low | µs | Yes | Yes | No | Code compiled to Wasm/JS | Cloudflare Workers; **not applicable to native ARM** |
| Confidential VMs | Adds protection from the host | +4–7% avg | Slower boot | No | Limited | Limited | TDX/SNP x86; CCA not in clouds | Azure/GCP CVMs; EC2 SNP (m6a/c6a/r6a) |

## 3. How the sandbox platforms do it

| Platform | Isolation | Fast start | Notes and source |
|---|---|---|---|
| AWS Lambda, Fargate | Firecracker | SnapStart: resume a snapshotted microVM; new Lambda MicroVMs launch from a snapshot, with suspend/resume | [NSDI'20](https://www.usenix.org/system/files/nsdi20-paper-agache.pdf), [SnapStart](https://docs.aws.amazon.com/lambda/latest/dg/snapstart.html), [MicroVMs](https://docs.aws.amazon.com/lambda/latest/dg/lambda-microvms-guide.html) |
| E2B | One Firecracker process per sandbox, own cgroup and netns, nftables egress firewall | Create = restore a template snapshot; uffd lazy memory; CoW NBD rootfs; pause stores diffs | [ARCHITECTURE.md](https://raw.githubusercontent.com/e2b-dev/infra/main/docs/ARCHITECTURE.md) |
| Modal | gVisor (default), plus a Cloud Hypervisor-based `runtime="vm"` since Oct 2026 | gVisor checkpoint/restore memory snapshots (~670k restores/day); GPU via nvproxy and cuda-checkpoint | [Modal + gVisor](https://modal.com/blog/modal-gvisor-maintainer), [VM sandboxes](https://modal.com/blog/vm-sandboxes-agent-computers) |
| Google Cloud Run | Gen1: gVisor. Gen2: microVM with a full kernel | Gen1 for fast cold start | [execution environments](https://docs.cloud.google.com/run/docs/about-execution-environments) |
| GKE Sandbox | gVisor RuntimeClass | <100 ms | [docs](https://docs.cloud.google.com/kubernetes-engine/docs/concepts/sandbox-pods) |
| Fly.io Machines | Firecracker on bare metal; Cloud Hypervisor for GPU Machines | Start a created Machine "well under a second" | [isolation](https://fly.io/blog/sandboxing-and-workload-isolation/), [GPUs](https://fly.io/blog/wrong-about-gpu/), [Machines](https://docs.fly.io/machines/overview) |
| Vercel Sandbox | Firecracker microVM per sandbox ("Hive") | Filesystem snapshots | [GA post](https://vercel.com/blog/vercel-sandbox-is-now-generally-available), [concepts](https://vercel.com/docs/sandbox/concepts) |
| CodeSandbox | Firecracker | Running-VM clone via memory snapshot, later userfaultfd + CoW; resume 0.5–2 s | [clone post (mirror)](https://dev.to/codesandboxio/how-we-clone-a-running-vm-in-2-seconds-39m3), [SDK fork](https://codesandbox.io/docs/sdk/fork) |
| Cloudflare | Workers: V8 isolates + namespaces/seccomp per process. Containers/Sandbox SDK: "a microVM with its own kernel" (VMM not named) | Restores a prepared VM: median 648 ms to interactive | [Workers security](https://developers.cloudflare.com/workers/reference/security-model/), [Containers](https://developers.cloudflare.com/containers/platform-details/architecture/), [faster sandboxes](https://blog.cloudflare.com/faster-agent-sandboxes/) |
| Daytona | "Container" class (namespaces, limits) and "VM" class (own kernel); snapshots/fork VM-only | Runtime and VMM not named: **UNVERIFIED** | [isolation](https://www.daytona.io/docs/en/isolation.md) |
| Morph Cloud | VM snapshot/branch/restore <250 ms (Infinibranch) | Hypervisor **UNVERIFIED** | [blog](https://cloud.morph.so/docs/blog/authors/morph-team) |
| Replit | Third-party reports: Cloud Hypervisor microVM per sandbox, runc inside | **UNVERIFIED** (no first-party post found) | [3P](https://runtimewire.com/article/replit-rebuilt-sandbox-engine-microvms-agent-workloads) |
| Koyeb | Kata + Cloud Hypervisor (moved from Firecracker for GPU) | "Light Sleep": snapshot/resume ~200 ms; dropped virtio-fs because it could not be reattached after restore | [blog](https://koyeb.com/blog/scale-to-zero-wake-vms-in-200-ms-with-light-sleep-ebpf-and-snapshots) |
| Northflank | Kata + Cloud Hypervisor; gVisor where nested virt is missing | (vendor claims) | [blog](https://northflank.com/blog/how-to-spin-up-a-secure-code-sandbox-and-microvm-in-seconds-with-northflank-firecracker-gvisor-kata-clh) |
| Blaxel | Firecracker; standby snapshots after 15 s idle, resume <25 ms | | [blog](https://blaxel.ai/blog/anatomy-of-a-runtime) |
| GitHub | Actions: a fresh VM per job; Codespaces: own VM; Agentic Workflows consolidated on Cloud Hypervisor | | [runners](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners), [gh-aw](https://github.github.com/gh-aw/blog/2026-09-05-cloud-hypervisor-consolidation/) |
| Anthropic | claude.ai code execution: gVisor; Claude Code locally: bubblewrap/Seatbelt; Cowork: a full VM | | [how we contain Claude](https://www.anthropic.com/engineering/how-we-contain-claude), [sandbox-runtime](https://github.com/anthropic-experimental/sandbox-runtime) |
| OpenAI | Codex cloud: "isolated containers" (runtime not stated); gVisor listed for some higher-risk tasks; local Codex: bubblewrap + seccomp | | [Codex environments](https://developers.openai.com/codex/cloud/environments), [Codex sandbox](https://openai.com/index/inside-the-codex-sandbox/), [gVisor users](https://gvisor.dev/users/) |
| Limrun (competitor) | iOS: real Macs running Simulator; Android: x86-64 emulators | iOS "snapshots" are app-state archives, not memory snapshots | [blog](https://limrun.com/blog/ios-simulators-in-the-cloud/), [docs](https://docs.limrun.com/llms-full.txt) |
| Corellium | Proprietary Arm hypervisor virtualising iOS and Android, on Graviton or appliances | | [site](https://www.corellium.com/ios-emulator-simulator-free-trial) |
| Appetize, BrowserStack, AWS Device Farm | Simulator streaming, or real devices | Hosting details **UNVERIFIED** | [Appetize](https://docs.appetize.io/platform/uploading-apps/ios), [Device Farm](https://docs.aws.amazon.com/devicefarm/latest/developerguide/welcome.html) |

Four patterns stand out:

1. Untrusted code gets a second kernel, either gVisor or a guest kernel in a
   VM. Plain containers are used for trusted code or as a layer inside one of
   those.
2. Fast start almost always means restoring a snapshot with lazy paging, and
   often forking copy-on-write.
3. Firecracker wins on density and snapshots. Cloud Hypervisor wins when
   devices (GPU) or migration matter.
4. Every iOS cloud we found uses Macs, real devices, or (Corellium)
   virtualised iOS on its own hypervisor. Nobody else runs iOS apps on Linux
   servers, so Sable has to pick its own isolation design.

## 4. Applying this to Sable

### 4.1 What Sable's workload looks like to a sandbox

Each property matters to a different option:

- **Trap-heavy.** Every Darwin syscall and Mach trap is a SIGSYS into Sable,
  about 85 ns per round trip natively ([native-arm.md](native-arm.md)). A UIKit
  app makes many: Mach messages, `psynch` (Darwin's futex-like locks), `kevent`
  and `mmap`. Sable then makes Linux syscalls itself to serve them.
- **Thread- and futex-heavy.** UIKit, libdispatch and QuartzCore run dozens of
  threads that hand work over through locks and run loops. In SandboxDemo the
  main thread, the render path and dispatch queues wake each other many times
  per frame.
- **A large read-only runtime.** dyld_sim maps a 2 GB shared cache privately;
  only touched pages are faulted in. Per-app private memory is about 51 MB
  ([real-runtime.md](real-runtime.md)). Sharing the runtime is most of our
  density story.
- **CPU rendering.** QuartzCore's compositor runs on the CPU in the app
  process, so rendering cost is CPU time and memory bandwidth, not syscalls.
- **Launch** is dominated by dyld_sim mapping and binding (0.3–0.8 s warm).
  The fork-server (zygote) work aims to remove that.

An isolation layer that taxes syscalls and futexes (gVisor) hurts the first two.
A layer that duplicates page cache (VM with virtio-blk) hurts the third. One
that allows neither snapshots nor fork (Nitro Sandboxes) hurts launch.

### 4.2 What we measured locally

Setup:

- an M3 Max running OrbStack's Linux 7.0 arm64 VM (14 vCPUs, 7.8 GB), shared
  with other work at a load average of 25–100;
- gVisor release-20261123.2 from the official apt repository, running `runsc
  do` inside a privileged container;
- the systrap and ptrace platforms; KVM was not tested, because the VM has no
  `/dev/kvm`.

These are not performance numbers: the load and the nested VM distort them,
and every row is one run. They are evidence of *whether things work* and of
the order of magnitude. The tools are committed as
[scripts/sandbox/sbench.c](../scripts/sandbox/sbench.c) and
[scripts/sandbox/firstframe-loop.sh](../scripts/sandbox/firstframe-loop.sh).

**Microbenchmarks** (`sbench 200000`, one run each):

| Operation | runc | gVisor systrap | gVisor ptrace |
|---|---|---|---|
| `getppid` syscall | 389 ns | 104 µs | 9.9 µs |
| Same, after installing a seccomp filter | 216 ns | 6.2 µs | 17 µs |
| futex ping-pong between two threads (round trip) | 5.0 µs | 258 µs | 254 µs |
| `pthread_create` + `join` | 1.9 ms¹ | 2.3 ms | 0.30 ms |
| Anonymous page fault (first touch) | 0.48 µs | 167 µs | 28 µs |
| 4 KiB `pread` from page cache | 0.16 µs | 120 µs | 12 µs |
| fork + exit + wait | 0.82 ms | 12.1 ms | 13.1 ms |
| **seccomp `RET_TRAP` → SIGSYS → return** (Sable's trap) | **0.85 µs** | **136 µs** | **119 µs** |

¹ The host was overloaded. The same binary measured 78 µs for this row a few
minutes later.

How to read it:

- **Sable's trap works under gVisor.** All 200,000 SIGSYS signals arrived,
  through gVisor's own seccomp implementation.
- **The systrap first-loop numbers are inflated.** The same syscall measured
  6 µs later in the run, so the warm-up and the load dominate. gVisor
  publishes its numbers only as charts, so we have no official figure to
  compare against. Lab must remeasure on idle Graviton.
- **The structure is what to plan around.** Under gVisor a Sable trap costs a
  host seccomp trap, a Sentry round trip, a synthesised signal, Sable's own
  Linux syscalls (each another round trip), and `rt_sigreturn` (one more). That
  is at least three Sentry round trips per Darwin syscall, and futex handoffs
  pay one each.

**Sable under gVisor.**

- **FirstFrame (sable-profile, native engine), five runs each.** It ran
  correctly under gVisor systrap: red first frame, the tap produced the next
  frame, and quit exited 0.

  | Phase | runc | gVisor systrap |
  |---|---|---|
  | Spawn to first frame | 43–159 ms (median 55) | 88–397 ms (median 152) |
  | Tap to frame | 19–89 ms (median 30) | 41–163 ms (median 67) |

  The `hello`, `compute` and `workload` fixtures also ran under gVisor, at
  similar wall time (30–76 ms either way).
- **SandboxDemo on the real iOS 27.2 runtime.** Apple's runtime was
  bind-mounted read-only into local Docker, as `scripts/density.sh` does.
  - Natively, N=1 under this load: first frame in 25 s, tap to frame p50
    344 ms.
  - Under gVisor it did not reach a first frame in either of two attempts.
    The first exited after about 4 minutes with `unexpected EOF` from the
    sandbox, cause not diagnosed. The second ran about 100 s and was then
    killed when the *whole Docker VM* ran out of memory. The kernel killed
    `gvisor_sentry`, with 16 GB of virtual size, along with unrelated
    processes.

  This is not a verdict: memory was tight and the host overloaded. But it
  shows the open questions are real. Does gVisor share or copy the 2 GB
  runtime mapping? How much does the futex-heavy launch path slow down? Lab
  must answer both on a quiet machine, and we should not run that experiment
  on this shared Mac again.

### 4.3 The options

#### A. Sable processes, hardened, with the guest split out of Sable's address space

This option has two parts. The first is cheap and should happen regardless.

**A1: harden what we have.**

- **A syscall allowlist after launch.** Replace "any syscall from host code"
  with an allowlist and argument filters for what the Darwin personality needs
  once the app runs. A second, stacked filter installed after dyld setup can
  only narrow the first. Even with an allowlist, a hijacked guest can still
  call whatever Sable is allowed to call, so the list must be small: no
  `execve`, no `ptrace`, no `bpf`, no io_uring, no new sockets except
  socketpair, and no mounts or namespaces.
- **Landlock.** Read-only for the runtime and the app bundle, read-write only
  for the app's data container and its frame ring; no TCP or UDP bind or
  connect (ABI 4 and 10; outbound traffic goes through a proxy Sable controls);
  scoped signals and abstract sockets (ABI 6). Landlock needs no privilege and
  stacks with seccomp.
- **A user namespace, network namespace and cgroup per app,** with
  `memory.max`, `pids.max` and `cpu.max`, a uid of its own, no capabilities,
  no_new_privs, and an inherited fd set closed down to the ring, the FIFO and
  the log.

This shrinks the kernel attack surface from "everything" to a few dozen
syscalls, and it confines the file system and network. It does not stop a
hijacked guest from corrupting Sable's own state for that app, or from
attacking the kernel through the remaining syscalls. Treat it as damage
limitation.

**A2: a split address space.** This is the gVisor systrap design applied to
Sable:

- **The guest process** holds only the guest's code and data, the runtime
  mappings and a small trusted stub page. Its seccomp filter traps every
  syscall except a handful issued from the stub's own address: futex wait and
  wake on a shared page, `rt_sigreturn`, and the memory calls (`mmap` of fds
  it already holds, `mprotect`, `munmap`) that the Sable process asks it to
  run. It has no other fds of value and lives in empty namespaces under
  Landlock. A guest that jumps to the stub can only do things that affect its
  own process. As we read gVisor's systrap source, its stub makes the same
  trade; we did not audit its exact filter
  ([systrap source](https://github.com/gvisor/gvisor/tree/master/pkg/sentry/platform/systrap)).
- **The Sable kernel process** holds the Darwin personality, Mach ports,
  dyld helpers, the frame ring and input. It maps the guest's memory from the
  same memfds, so it can read syscall arguments without copying. It runs under
  its own A1 hardening.
- **A trap** becomes SIGSYS in the guest thread. The stub writes the registers
  to a per-thread shared slot and wakes a Sable thread; Sable serves the call
  and writes the result back; the stub resumes the guest. Spinning briefly on
  the slot before sleeping (as systrap's `sysmsg` does) avoids two context
  switches per trap when both sides are on cores.
- **The runtime stays shared.** The guest maps the runtime files from
  read-only fds, so page-cache sharing is unchanged.

What A2 buys:

- the attacker has to break Sable's personality, which is mostly memory-safe
  Rust;
- even then, they reach only Sable's own A1 allowlist;
- it runs on any Linux host with no KVM or bare metal, in any container
  platform, at process density.

That makes it the only option that is both strong and anywhere.

What it costs:

- **A cross-process round trip per Darwin syscall.** That is roughly 1–3 µs
  with futex wakeups, or a few hundred ns spinning, against about 85 ns today.
  It must be measured on the lifecycle-churn fixture (9M services) and on
  SandboxDemo.
- **Real engineering work.** Thread creation, signals, `mmap` on the guest's
  behalf and fork for the zygote all have to be designed across two processes.
- **An audit-grade Darwin personality.** Every Mach message and syscall
  argument parser becomes attack surface, and needs fuzzing like the product
  layer's parsers ([security.md](security.md)).

#### B. gVisor around Sable

Run each app's Sable process, or each customer's set, under `runsc` with the
systrap platform on ordinary Graviton instances, or KVM on metal.

**For:**

- it works today without engine changes (measured: FirstFrame);
- its security story is the industry's best-audited user-space kernel;
- it needs no virtualisation hardware;
- checkpoint/restore and GPU proxying come with it.

**Against:**

- **Double interposition.** Every Darwin trap pays gVisor on top of Sable, and
  every futex handoff and page fault too (4.2). On arm64 there is no systrap
  syscall patching to soften it. A UIKit launch or animation is exactly the
  workload gVisor is slowest at.
- **Memory is uncertain.** If the runtime's private file mappings end up in the
  Sentry's memory rather than mapped from host page cache, density collapses.
  Our one real-runtime attempt ran the VM out of memory.
- **Duplicated work.** gVisor's value is a second kernel, and Sable already is
  one. B pays for two.

B is the right fallback where KVM is unavailable and A2 does not exist yet, if
W1–W4 show acceptable cost.

#### C. One microVM per customer

**Firecracker on Graviton metal:**

- Each customer gets a VM running a minimal Linux guest, `sabled`, and that
  customer's apps as processes. The VM boundary separates customers; A1
  separates one customer's apps from each other.
- The runtime is on a read-only virtio-pmem device, mounted `ro,dax` in the
  guest, so every VM maps the same host page-cache pages.
- Launch comes from per-app snapshots. After an app's first launch to first
  frame, snapshot the VM (or a template VM per runtime and device type, before
  any customer data). Later launches restore with uffd lazy paging, and
  concurrent clones share all unwritten pages.
- Clones must reseed. VMGenID covers the kernel RNG; Sable must refresh
  user-space entropy, Mach port names and identities, and the app's own UUIDs
  ([sandbox-design.md](sandbox-design.md) already lists clone sentinels).

**Cloud Hypervisor** offers the same pmem route, plus VFIO for a future GPU
renderer, CPU and memory hotplug and live migration. Its virtio-fs has no DAX
upstream, so it does not share the runtime better than Firecracker (2.6). Use
it when we need a GPU in the VM.

**For:**

- the strongest common boundary: a guest-kernel exploit stays in that
  customer's VM;
- no per-trap cost, because Darwin traps stay inside the guest;
- snapshots give the fastest launches anyone ships.

**Against:**

- **Bare metal.** arm64 KVM on EC2 needs `.metal` instances (the smallest
  Graviton4 metal sizes are the 96-vCPU c8g.metal-24xl and m8g.metal-24xl). There is no nested virtualisation on
  Graviton, so many small hosts are out.
- **Per-VM overhead.** Guest kernel memory (tens of MB) and a page-cache-free
  boot path, or the duplication if pmem/DAX does not work as expected.
- **Snapshot bookkeeping.** Per-app snapshots take disk and need invalidation
  when the app or runtime changes.
- **No GPU** in Firecracker.

**Nitro Sandboxes** (2.5) are the variant without bare metal: a strong
boundary on any Graviton size, but no snapshots, no pmem and no overcommit.
Each VM would hold its own runtime pages and pay a cold launch.

#### D. Combinations

- **D1 = C + A1 (recommended now).** A VM per customer, hardened processes per
  app inside it.
- **D2 = C + A2 (target).** The same, with the guest split out. Two
  independent layers: an attacker needs a Sable bug and then a guest-kernel and
  KVM bug.
- **D3 = B + A1 (fallback without KVM).** gVisor per customer, hardened Sable
  inside. gVisor applies seccomp and Landlock-like restrictions itself, so A1's
  value inside gVisor is mostly limiting the blast radius between one
  customer's apps.
- **D4 = A2 alone (long-term density tier).** Multi-tenant hosts with no VM,
  once A2 is fuzzed and externally reviewed. This is what gVisor users accept
  today with gVisor; it would let Sable put many small customers on one host at
  process density.
- **Not recommended:** gVisor inside a microVM (three kernels, little gain);
  confidential VMs as the tenant boundary (wrong threat model, and kills
  sharing).

### 4.4 Recommendation

1. **Now, in the engine (small): A1.** A post-launch syscall allowlist,
   Landlock, per-app user/network namespaces, cgroups. It is needed in every
   design. It also makes every `not supported` path explicit: a syscall Sable
   does not expect becomes a clear failure instead of silently reaching Linux.
2. **Tenant boundary: Firecracker microVM per customer on Graviton metal.**
   - The runtime on read-only virtio-pmem with guest DAX.
   - Per-app snapshot restore for launch, and copy-on-write clones for
     concurrency.
   - The jailer, cgroups per VM, and no network except a proxy over vsock.

   This follows Lambda, E2B and Fly, keeps the runtime shared, and makes Sable's
   own bugs a per-customer problem. If lab finds pmem/DAX sharing does not work
   on arm64 guests, fall back to clones from a per-runtime template snapshot,
   which share pages through the snapshot file.
3. **Where KVM is not available**, such as customer-hosted deployments, E2B or
   Modal, or small Graviton instances: gVisor (D3) if W1–W4 show the cost is
   acceptable. Otherwise Nitro Sandboxes for customers who need a hard
   boundary and can accept a cold launch.
4. **Build A2 next** as defence in depth (D2), and as the route to a no-VM,
   high-density tier (D4) once it has been fuzzed and reviewed. Its cost on the
   trap path decides whether D4 is competitive. W2 and W3 measure that cost
   with a prototype.
5. **Keep confidential mode** (Nitro confidential sandboxes) as a premium
   option for customers who must keep their app binary and data from us.
6. **On x86 hosts,** the ARM-to-x86 translator controls every instruction, so
   it could enforce software fault isolation in-process, the Wasm way. Treat
   this as a design note for the translator, not a plan.

What would change the recommendation:

- gVisor's cost on SandboxDemo is under 15% for launch and for p99 tap to frame,
  and the runtime stays shared (W3, W4). Then B on non-metal Graviton is
  cheaper to operate than metal plus Firecracker, and becomes the primary
  design.
- pmem/DAX and clone sharing both fail on arm64. Then C loses its density edge,
  and A2 matters sooner.
- Prototype A2 costs under 1 µs per trap (W2). Then D4 is attractive early.

## 5. Benchmark matrix for lab

This is the complete spec. It replaces lab's queued "processes vs microVM"
task.

### 5.1 Licensing gate

[real-runtime.md](real-runtime.md) leaves open whether Apple's runtime may run
on non-Apple servers; it is the person's decision. Until it is made:

- run W1, W2, W4 (synthetic) and W5 with Sable's own FirstFrame app and the
  repository's original fixtures;
- treat W3 and the real-runtime column of W4 as **blocked**.

Lab must not copy an Apple runtime to EC2 without that decision.

### 5.2 Hosts

| ID | Instance | Why |
|---|---|---|
| H1 | c8g.metal-24xl (Graviton4, 96 vCPU, 192 GiB) | arm64 with KVM: Firecracker, Cloud Hypervisor, gVisor KVM and systrap, processes. The main host. |
| H2 | c8g.4xlarge (16 vCPU, non-metal), Nitro Enclaves enabled at launch | arm64 without KVM: processes, gVisor systrap, Nitro Sandboxes. Is the no-metal tier viable? |
| H3 | m9g.metal-48xl (Graviton5), if lab's account has it | Repeat the H1 headline numbers on the newest generation (Firecracker ≥ v1.17). Optional. |
| H4 | c8i.4xlarge with nested virtualisation, and c8i.metal-48xl | x86 only: nested vs metal KVM overhead for Firecracker on the JIT fixtures. Informs a future x86 fleet; optional, lowest priority. |

For every host:

- one region and AZ, fresh instances, Amazon Linux 2023 kernel 6.18 (needed
  for Nitro Sandboxes on Graviton) or Ubuntu 24.04 with 6.8+;
- the same kernel for host and guest across the matrix;
- recorded: firmware, kernel, CPU model and microcode;
- `cpufreq` settings recorded, SMT as shipped (Graviton has none), and no other
  load.

### 5.3 Backends

| ID | Backend | Config |
|---|---|---|
| P0 | Process | Sable in Docker with runc, as in [deploy.md](deploy.md) (`--cap-drop ALL`, no-new-privileges, default seccomp). The baseline. |
| P1 | Hardened process | P0 plus A1 when the engine has it. Until then, approximate it: an outer seccomp allowlist built from P0's observed syscalls (`strace -f -c`), a Landlock wrapper over the paths, `--network none`, a userns-remapped uid and a cgroup with memory/pids/cpu limits. |
| G1 | gVisor systrap | release ≥ 20261123, `runsc --platform=systrap --network=none`, default overlay (`root:self`), runtime bind-mounted read-only. |
| G2 | gVisor systrap, tuned | As G1, plus `--overlay2=none` and `--file-access=exclusive` for the runtime mount. Tests whether runtime pages are host-mapped. |
| G3 | gVisor KVM | `--platform=kvm` on H1 only. Record whether it runs on arm64 at all. |
| F1 | Firecracker, block | v1.18, jailer, 1 or 2 vCPU, 1 GiB, minimal guest kernel; runtime on read-only virtio-blk. The duplicated-page-cache control. |
| F2 | Firecracker, pmem+DAX | As F1, but runtime on virtio-pmem `read_only`, mounted `ro,dax` (ext4 or xfs image, 2 MiB-aligned). |
| F3 | Firecracker, snapshot clone | F2 snapshotted after the app's first frame, restored with the `Uffd` backend and with `File`. N concurrent clones from one snapshot. |
| C1 | Cloud Hypervisor, virtio-fs | v55, virtiofsd, `shared=on`, no DAX. Confirms that virtio-fs without DAX duplicates pages. |
| C2 | Cloud Hypervisor, pmem | `--pmem file=...,discard_writes=on`, guest DAX. Compare with F2. |
| N1 | Nitro Sandbox | Firecracker v1.18 `PUT /enclave` on H2, direct mode, then confidential mode, 2 vCPU, 1–2 GiB. |
| S1 | Zygote | When the zygote Fin lands: fork-server launch inside P1 and inside F2, against F3's snapshot launch. |

### 5.4 Workloads

| ID | Workload | What it isolates |
|---|---|---|
| W1 | `scripts/sandbox/sbench.c`, 2M iterations, 10 runs | Raw cost of the primitives Sable uses: syscall, futex ping-pong, thread create, page fault, pread, fork, seccomp RET_TRAP round trip. Run inside every backend, including in the guest for F/C/N. |
| W2 | Sable trap path: the lifecycle-churn fixture (1M allocations, 9M services; [native-arm.md](native-arm.md)) and `workload.macho`, native engine, 10 runs | Cost per Darwin trap under each backend: wall time ÷ trap count. Rerun with the A2 prototype when it exists. |
| W3 | SandboxDemo on the real runtime (licensing gate). `scripts/density-bench.py` with `--taps 10 --idle 20 --settle 30` | Launch cold (drop caches) and warm, tap-to-frame p50/p99, CPU per frame during animation, idle CPU, PSS/USS per instance. The futex- and thread-heavy real workload. |
| W4 | Runtime sharing. (a) Synthetic, licence-free: a 2 GiB file mapped `MAP_PRIVATE` read-only, with a fixed 300 MiB set of pages touched, held 60 s. (b) Real: W3's SandboxDemo, N=1…128. | Host memory per added instance: does N instances cost N × touched pages or 1 ×? |
| W5 | FirstFrame (sable-profile) with `scripts/sandbox/firstframe-loop.sh`, 100 launches | Launch and input latency at low cost, licence-free. Launch storm: 50 launches at once. |
| W6 | Density ceiling: add instances of W5 (and W3 when allowed), each tapped once per second, until p99 tap-to-frame exceeds 100 ms or any launch fails or OOMs | Apps per host at a latency bound. The number we sell. |
| W7 | Snapshot lifecycle for F3/C2/G1: snapshot size and time, restore to first interactive frame (time from restore call to a frame after a tap), clone-uniqueness sentinels (fresh RNG output, different UUIDs, no leftover files from the template) | Whether snapshots give a safe sub-second launch. |

### 5.5 Matrix

Run every cell marked ✓, in randomised block order: each block runs every
backend once, and there are at least 10 blocks.

| | P0 | P1 | G1 | G2 | G3 | F1 | F2 | F3 | C1 | C2 | N1 | S1 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| W1 | ✓ H1,H2 | ✓ | ✓ H1,H2 | | ✓ | ✓ | | | ✓ | | ✓ | |
| W2 | ✓ H1,H2 | ✓ | ✓ H1,H2 | | ✓ | ✓ | | | | | ✓ | |
| W3 (gated) | ✓ | ✓ | ✓ | ✓ | ✓ | | ✓ | ✓ | | ✓ | ✓ | ✓ |
| W4a synthetic | ✓ | | ✓ | ✓ | | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| W4b real (gated) | ✓ | | ✓ | ✓ | | ✓ | ✓ | ✓ | | ✓ | | ✓ |
| W5 | ✓ H1,H2 | ✓ | ✓ H1,H2 | | ✓ | ✓ | ✓ | ✓ | | | ✓ | ✓ |
| W6 | ✓ | ✓ | ✓ | | | | ✓ | ✓ | | | ✓ H2 | ✓ |
| W7 | | | ✓ | | | | | ✓ | | ✓ | | ✓ |

Concurrency levels for W3, W4 and W6: N = 1, 2, 4, 8, 16, 32, 64, 128, then
doubling until failure. One app per VM for F/C/N, unless noted. Add one run of
F2 with 8 apps per VM, the per-customer layout.

H4 (x86): W1 and W2 (JIT fixtures) for F1, nested against metal.

### 5.6 Metrics

**Latency:**

- launch to first frame: cold, warm and from snapshot;
- tap to changed frame: p50, p95, p99, max;
- restore to interactive.

**CPU:**

- per frame and at idle, from `cgroup cpu.stat` for processes and gVisor, and
  from VMM threads for VMs;
- host-wide utilisation;
- `perf stat`: context switches, cycles in kernel against user, page faults.

**Memory**, counted at host level, not inside the guest:

- MemAvailable drop per added instance;
- PSS and USS of the Sable processes, the Sentry, or the VMM;
- `memory.current` and `memory.stat` (anon, file, shmem) per cgroup;
- for the runtime file, resident pages with `fincore`.

For VMs, also record guest MemTotal against host RSS.

**Reliability:** successful launches out of attempts, OOMs, VMM or Sentry
crashes, and timeouts. Keep failed samples, as
[sandbox-design.md](sandbox-design.md) requires.

**Per-trap cost (W2):** (backend wall time − P0 wall time) ÷ trap count. Get
the trap count from a P0 run with Sable's trap counter, or `strace -c` on
SIGSYS.

**Density:** the largest N that holds the W6 latency bound, and the host
memory and CPU at that N.

**Cost:** apps per host-hour at the W6 bound, times the on-demand price, so
metal and non-metal compare directly.

### 5.7 Method

- Pin and record all versions: Sable commit, Firecracker, Cloud Hypervisor,
  gVisor, guest kernel config, host kernel. Store configs and hashes with the
  results, as `scripts/aws-smoke.py` does.
- Warm-up runs are discarded and recorded. Cold runs drop the host page cache
  (and the guest's, for VMs) and say so.
- Report the median and p95 with bootstrap 95% confidence intervals across
  blocks.
- For VMs, pin VMM vCPU threads only in a separate, labelled run. The default
  is unpinned, because that is how we would operate, but the earlier nested
  experiment failed unpinned ([sandbox-design.md](sandbox-design.md)), so
  record both.
- Security sanity checks per backend, recorded as pass/fail. Make each check
  from inside the sandbox, as the app's uid:
  - `ls /proc/1/root` or the host root is not visible;
  - writing the runtime fails;
  - an outbound TCP connect fails;
  - `io_uring_setup` is refused;
  - `ptrace` of a sibling fails.

  For the VM backends, add: two clones show different `getrandom` output and
  `/proc/sys/kernel/random/boot_id`.
- Clean up everything; zero residual instances, volumes, security groups and
  keys, as the existing harness does ([aws.md](aws.md)).

### 5.8 Deliverables from lab

- `evidence/sandbox/<date>/` with raw journals, configs and a RESULTS.md that
  has one table per workload and the W6 density table: apps per host and cost
  per app-hour for each backend at the latency bound.
- Explicit answers to these questions:
  1. Does gVisor (G1/G2) share the runtime's pages across sandboxes?
  2. What does gVisor add per Darwin trap (W2) and to SandboxDemo's p99 tap
     to frame (W3)?
  3. Does pmem+DAX (F2, C2) share runtime pages across VMs on arm64?
  4. How long does a restore to an interactive frame take (F3)?
  5. Are Nitro Sandboxes (N1) viable for Sable, and at what density?
  6. Does G3 (gVisor KVM) work on Graviton?

## 6. What we could not verify

- **gVisor:**
  - systrap's per-syscall cost on Graviton, and its numbers in general (the
    official guide gives charts, not figures);
  - whether gVisor maps read-only bind-mounted files from host page cache by
    default;
  - production status of its arm64 KVM platform.
- **Why SandboxDemo failed under gVisor** in our first attempt. The second was
  an OOM of the whole VM.
- **Firecracker pmem+DAX:** that it shares host pages across VMs on arm64
  guests in practice. Inferred from how DAX works, not measured.
- **Nitro Sandboxes:** boot time and overhead.
- **Platforms:** the isolation used by Daytona, Morph, Freestyle, Runloop and
  Replit (third-party only), by Cloudflare Containers (VMM not named), and by
  OpenAI's Codex cloud containers.
- **Other projects:** Edera's licence and arm64 support, CubeSandbox's figures,
  and Hyperlight Wasm's 1–2 ms start.
- **Hardware:** EC2 TDX (none found) and Arm CCA availability in any cloud
  (none found).
- **CVE details:** fixed kernel versions for CVE-2022-0185 and CVE-2022-0492
  were not checked.

## 7. Phase 2: splitting the guest out of Sable's address space

Phase 1 (A1 in 4.3) is in the engine; [security.md](security.md) has what it
blocks. It cannot stop a hostile app from corrupting Sable's own state,
because the app runs inside Sable's address space. This section designs A2,
the split, and measures its transport on Graviton4. The prototype is the
transport only (`scripts/sandbox/splitbench.c`): no Darwin call runs through
a real supervisor yet.

### 7.1 Shape

Two processes per app:

- **The guest process (G)** holds the app's and the runtime's mappings, its
  heap and stacks, the commpage, one shared *slot* page per thread, and a
  small stub page. Its seccomp filter allows only futex, rt_sigreturn,
  exit/exit_group, mmap/mprotect/munmap/madvise (never W+X), clone with
  thread flags, and recvmsg on its one control socket (an argument check on
  the fd), for the file descriptors the supervisor hands it. It opens no
  files and has no sockets, so Landlock gives it nothing at all. It lives in
  empty namespaces where the host allows them. The stub is not trusted: the
  app can rewrite it, but then it holds only G's own privileges.
- **The supervisor (K)** is today's Sable minus the guest: the Darwin
  personality, Mach ports and services, the dyld helpers, the agent's host
  side, the frame ring and input. It keeps the Phase 1 sandbox.

### 7.2 A call

1. **Entry without a signal.** At map time Sable rewrites `svc #0x80` into a
   branch to the stub, as the native backend already does for its traps.
   It already scans every executable page of the 2 GB shared cache for the
   TPIDRRO rewrites with a cached index, so the scan costs nothing new.
   SIGSYS stays as the fallback for code made after load (JIT), and faults
   still arrive as signals.
2. **Doorbell.** The stub stores the registers in its thread's slot and
   spins for up to about 20 µs, then sleeps on a futex in the slot. K keeps
   one thread per guest thread, which waits the same way. Darwin calls that
   block (ulock waits, kevent, mach_msg receive) block K's thread; G's stub
   then sleeps on its futex.
3. **Memory.** K reads arguments and writes results in G's memory directly.
   Every anonymous guest mapping is a memfd mapped at the same address in
   both processes (Sable's arena is reserved in both), so Sable's `rd64` and
   `wr64` code keeps working on raw pointers. Private file mappings (the
   shared cache's dirty `__DATA`) are not shared; K reaches those with
   `process_vm_readv`/`writev` (0.5 µs a call, below).
4. **Effects in G.** Calls that change G's address space (mmap,
   vm_allocate/deallocate/protect, madvise), create threads, or patch code
   come back as an *operation* in the reply, which the stub carries out
   before it returns to the app. That is the same one Linux call Sable makes
   in-process today, with no extra round trip.
5. **Calls the stub answers itself**: `errnoAddress` and gettimeofday (4,000
   of a SandboxDemo launch's 20,400 calls) need no K.

### 7.3 Measurements

`splitbench.c` on c8g.4xlarge (Graviton4, Linux 7.0, quiet box: load under
1), three runs, guest and supervisor pinned to different cores. One call is a
trapped `getpgid`; the supervisor's work is one store.

| Path | ns per call |
|---|---|
| **Today**: seccomp RET_TRAP, SIGSYS handler in the same process | 1135-1139 |
| SIGSYS in G, slot + futex to K and back | 7020-7140 |
| SIGSYS in G, slot, both sides spin | 1440-1470 |
| SIGSYS in G, spin 20 µs then futex | 1710-1750 |
| **svc rewritten to a stub call**, futex | 1900-5000 (unsteady) |
| **svc rewritten**, spin 20 µs then futex | 396 |
| **svc rewritten**, spin | 235-291 |
| seccomp RET_USER_NOTIF, K answers on the listener fd | 5200-5250 |
| K reads 64 B of G with process_vm_readv (4 KiB) | 487 (735) |
| the same through /proc/PID/mem | 497 |

On Graviton4 the signal costs most of today's trap. The same benchmark gives
391 ns for today's path on an M3 Max, so most of the 1.1 µs here is Graviton4
saving and restoring a signal frame. A split that avoids the signal is
*faster* than today's in-process trap.

How many calls the bar's workloads make (Sable's call inventory,
SandboxDemo with the real runtime):

- **launch to first frame**: about 20,400 (10,500 BSD, 4,300 Mach, 5,600
  dyld helpers), of which 4,700 change memory;
- **animation**: about 740 a second, 12 a frame at 60 fps;
- **a tap**: about 110.

Projected cost of the transport, against today's trap at 1.14 µs:

| Design | Launch | Per frame | Per tap |
|---|---|---|---|
| Today | 23 ms | 14 µs | 125 µs |
| svc rewritten, spin then futex | 8 ms (15 ms less) | 5 µs | 44 µs |
| SIGSYS, spin then futex | 35 ms (+12 ms) | 21 µs | 190 µs |
| SIGSYS, futex only | 145 ms (+122 ms) | 85 µs | 780 µs |
| USER_NOTIF | 106 ms (+83 ms) | 63 µs | 575 µs |

These come from counts times measured round trips. They are not end-to-end
runs.

### 7.4 Against the bar

- **Frame rate and tap latency** ([bar.md](bar.md): 60 fps, tap to frame p99
  under 16 ms) are safe with every design: even the slowest adds under
  0.1 ms a frame and under 1 ms a tap. Today's tap p99 on Graviton is
  41-50 ms for reasons that have nothing to do with traps.
- **Launch** (warm under 300 ms, cold under 1 s; SandboxDemo is at 650 ms
  warm today) rules out the signal-and-futex and USER_NOTIF designs: they
  add 80-120 ms. With rewritten `svc` and spin-then-sleep doorbells, the
  split costs nothing on launch and saves about 15 ms.
- **CPU**: spinning burns at most 20 µs per wait on each side. At 740 calls
  a second that is at most 1.5% of a core on each side per animating app,
  and nothing for an idle app, whose calls block.

So A2 can meet the bar, if it is built with `svc` rewriting and
spin-then-sleep doorbells. That is the design to implement.

### 7.5 What is unsolved

- **The zygote and shared memory pull against each other.** The zygote's
  launch speed comes from fork copy-on-write; K's direct access comes from
  memfd mappings shared between G and K. Fork a G whose memory is
  MAP_SHARED, and every child shares the template's memory instead of
  copying it on write. The options are:
  - copy the template's dirty anonymous pages into fresh memfds per launch
    (about 50 MB, about 10 ms), which ends their sharing between launches
    and may add up to that much private memory per app;
  - keep G's memory private and have K reach it only through
    process_vm_readv/writev (0.5 µs a call, several per Darwin call: about
    +20-40 ms a launch);
  - share only a heap arena that Sable allocates, and use process_vm_* for
    the rest.

  This needs a measurement of how many of a forked child's pages stay
  shared today before choosing.
- **Engineering size.** Every place Sable touches guest memory or the
  guest's address space has to go through slots and operations: the loader,
  `mem.rs`, the helpers, Mach message copy-in and copy-out, the agent. Signals
  (Darwin signals, thread_get_state sampling) cross the process boundary.
  Threads double, one in K for each in G.
- **The Darwin personality becomes the boundary.** Every Mach message and
  syscall argument parser in K faces the app directly, and has to be fuzzed
  as the product layer's parsers are ([security.md](security.md)).

### 7.6 Step 1 built: direct entry (SABLE_TRAP=direct)

The entry half of 7.2 is in the engine (`darwin/direct.rs`), still in one
process. It is the default since it passed fin:kernel's stress (workloop and
workqueue races, back-to-back launches); `SABLE_TRAP=signal` restores the trap. Every `svc #0x80` Sable maps is
rewritten into a branch to a per-site island, which calls Sable's existing
dispatch without a signal. x18 (Apple's reserved platform register) points at
the thread's context. The calls that rewrite the whole frame (workqueue
park, sigreturn, thread exit) keep the trap through a real `svc` in the island.
Where the sites are decided how easy this was: the 2 GB shared cache holds
exactly one `svc #0x80` and dyld_sim none, so nearly every guest call goes
through Sable's own libsystem images and stubs, which Sable maps beside an
island window. A Foundation run rewrites 607 sites and leaves none out of
reach.

Measured on a clean c8g.4xlarge (`graviton-clean-sec`: no macOS files,
Sable's libsystem, load under 1.7), signal and direct interleaved, two bar
runs each:

| | signal (today) | direct |
|---|---|---|
| Mach trap round trip (trapbench) | 1327-1339 ns | 69 ns |
| getppid (one host syscall) | 1603-1609 ns | 304-307 ns |
| kevent, nothing ready | 2223-2244 ns | 941-947 ns |
| SandboxDemo warm launch (median of 5) | 646 / 644 ms | 610 / 600 ms |
| SandboxDemo cold launch | 1.21 / 1.21 s | 1.15 / 1.16 s |
| UIKitTemplate warm launch | 399 / 394 ms | 371 / 367 ms |
| CPU under 30 taps a second | 37% | 33% |
| animation, small / full | 59.6-59.7 / 59.2-59.5 fps | 59.6-59.7 / 60.4 fps |
| tap to frame p50 / p99 | 21.5, 12.8 / 40.6, 40.3 ms | 21.1, 24.0 / 36.4, 42.3 ms |
| PSS | 454 / 289 MB | 454 / 289 MB |

So the direct entry by itself takes 30-45 ms (6-7%) off a warm launch and
10% of the CPU an app burns under input. It does not change frame rate or
tap latency, whose misses against [bar.md](bar.md) (tap p99 under 16 ms;
warm launch under 300 ms) lie elsewhere. The real-runtime, zygote, sandbox
and dx suites pass in direct mode, and `tests/direct.rs` checks that the
fixtures print exactly what they print on the trap path.

Next are steps 2 and 3. Step 2 serves the call on a paired Sable thread
through the slot, with spin-then-futex waits, still in one process. That
measures the doorbell on real apps; 7.3 projects about 0.4 µs a call, which
is what this step saved. Step 3 moves that thread into the supervisor
process.

### 7.7 Step 2 built: the doorbell (SABLE_TRAP=doorbell)

The transport half of 7.2 is in the engine behind `SABLE_TRAP=doorbell`,
still in one process.

- **The call.** A guest thread posts each call (already saved by the direct
  entry) through a slot in its context page, then waits: it spins for 20 µs,
  then sleeps on a futex.
- **Its server.** A host thread made on the guest thread's first call,
  serving only that thread, waits the same way. It runs `dispatch` with the
  guest's thread record as its `cur()` (`mod.rs` `SERVING`, built on
  fin:kernel's port-keyed identity), then answers.
- **What stays on the guest thread.** Calls that rewrite the frame or end
  the thread keep the trap there; thread exit also stops the server.
- **Signals.** Handlers on a guest thread whose call is being served read
  the call from the context page, not the record the server owns.
- **Zygote templates** keep direct calls, because the fork point must be
  single-threaded.

Measured on a clean c8g.4xlarge (`graviton-clean-sec`, load under 0.7,
main 79a2f35 plus step 2), the three modes interleaved, bar runs twice each:

| | signal | direct (default) | doorbell |
|---|---|---|---|
| Mach trap round trip | 1327-1349 ns | 71-72 ns | 411-429 ns |
| getppid | 1592-1600 ns | 307 ns | 665-717 ns |
| kevent, nothing ready | 2234-2244 ns | 939-941 ns | 1325-1336 ns |
| SandboxDemo warm launch | 574 / 574 ms | 546 / 547 ms | 541 / 543 ms |
| SandboxDemo cold launch | 0.71 / 0.72 s | 0.69 / 0.69 s | 0.68 / 0.68 s |
| UIKitTemplate warm launch | 362 / 363 ms | 343 / 343 ms | 340 / 342 ms |
| animation, small / full | 59.6-59.7 / 61.2 fps | 59.7 / 62.5-62.6 fps | 59.6-59.7 / 62.1 fps |
| CPU, full animation | 100% | 100% | 109% |
| CPU under 30 taps a second | 32.6% | 28.6-29.2% | 32.7-33.1% |
| tap to frame p99 | 41.6 / 36.0 ms | 41.0 / 41.0 ms | 35.9 / 35.5 ms |
| PSS | 400 / 266 MB | 400 / 266 MB | 400 / 266 MB |

fin:kernel's stress (`tests/kernel.rs`: workloop races, workqueue thread
requests, the animation soak) passes with the doorbell.

So the doorbell costs what 7.3 projected: about 0.35 µs a call over the
direct entry, still a third of today's signal. It costs nothing measurable in
launch, frame rate or tap latency. Its price is CPU: spinning adds about 9% of
a core under continuous animation and 4 points under input. Measured against
[bar.md](bar.md), the split's transport is not what stands between Sable
and the bar: warm launch (543 ms against under 300 ms) and tap p99 (36 ms
against under 16 ms) miss for other reasons.

Step 3 moves each server into a supervisor process: shared memory at
identical addresses for anonymous guest memory, process_vm_* for the rest,
and the zygote question in 7.5. The doorbell's cost should barely change,
since cross-process futexes and spinning on shared memory cost what they cost
in-process (7.3 measured 0.40 µs across processes).
