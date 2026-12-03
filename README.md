# Keld

Mobile runtime research for running agent workloads on less hardware.

The first module is **[Sable](modules/sable)**: an MIT-licensed ARM64 Mach-O loader,
reference interpreter, and ARM64-to-x86-64 translator with a small Darwin call
dispatcher. The implementation lives here; it does not shell out to QEMU, a Mac,
or an existing emulator.

**Real runtime:** `sable sim` runs unmodified iOS Simulator binaries with Apple's
own simulator runtime (dyld_sim, libSystem, libdispatch, libobjc, Foundation,
UIKit) natively on Linux arm64, with Sable acting as the Darwin kernel and host
dyld. Foundation command-line tools match the real Simulator's output byte for
byte; UIKit and SwiftUI apps reach `UIApplicationMain`'s run loop. See
[docs/real-runtime.md](docs/real-runtime.md).

**Use it:** `sable run FirstFrame.app`, then `sable screenshot` and `sable tap X Y`,
or connect an agent with `sable mcp`. One daemon (`sabled`) manages many devices
on a host and serves an HTTP/JSON API, MJPEG/WebSocket streams and MCP. It runs
unprivileged in a container on arm64 and x86_64.
[Quick start](docs/quickstart.md) · [AGENTS.md](AGENTS.md) · [API](docs/api.md) ·
[what works today](docs/support-matrix.md) · [deploying](docs/deploy.md).

**Install:** `curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh | sh`
builds from source. There are no signed releases yet. To check the source before
it is extracted, pin a commit and the SHA-256 of its tarball:
`SABLE_REF=COMMIT SABLE_SHA256=HASH`. A mismatch stops the install
([quick start](docs/quickstart.md#1-install-one-command)).

**Build on Linux:** `sable build` turns SwiftPM packages, `.xcodeproj` and
`.xcworkspace` projects into signed iOS Simulator apps on Linux with the
open-source Swift toolchain and an SDK imported from your own Xcode
(`sable sdk import`). Storyboards and xibs compile with Sable's own NIB
compiler; the results run unchanged on Apple's Simulator and match Xcode
builds pixel for pixel on the corpus. See [docs/build.md](docs/build.md).

**Current stage:** original freestanding iOS Simulator-targeted assembly and
compiled C executables, including writable arrays, stack frames, nested calls and
explicitly supplied original dynamic libraries. A restricted eager linker handles
pointer rebasing, export tries and two-level symbol binding, including supported
[64-bit chained fixups](docs/chained-fixups.md).
Supported C initializers run before main in a checked dependency order with a
shared guest instruction budget; see [startup behavior](docs/initializers.md).
Plain C [thread-local variables](docs/tls.md) support private scalar storage for
one logical context per run, including constructor access and fresh-run reset.
A bounded [Objective-C2 root-class runtime](docs/objc.md) registers original
metadata in absolute/compact formats and dispatches scalar class/instance
messages to guest ARM64 methods. Static [protocol registration and introspection](docs/protocols.md)
checks names, identities and direct declared adoption.
The [scalar superclass/Super2 profile](docs/super.md) adds inherited methods and
real guest super calls for a root and direct subclasses, including dylib parents.
Bounded [instance creation/disposal](docs/instances.md) adds private zeroed storage,
lifetime checks and scalar object-pointer methods alongside TLS and constructors.
Validated [Q payload fields](docs/payload.md) add real getter/void-setter execution,
inherited storage and class-size-based extra-byte boundaries.
An original [constant-string framework slice](docs/strings.md) executes non-ARC
literal reads through guest NSString and scalar libc methods.
The [ordinary ownership slice](docs/ownership.md) adds bounded ARC counts, nested
pools and guest deallocation. Its guest ASCII uppercase method allocates and
transforms real input; the retained SDK-linked Foundation console test also
completes locally with our original providers.
Sable does not boot Apple's Simulator, load UIKit or run ordinary iOS apps yet.
There is no measured performance comparison against Macbox or Limrun.

```sh
cargo test --release
cargo run --release -- inspect modules/sable/fixtures/bin/hello.macho
cargo run --release -- run modules/sable/fixtures/bin/hello.macho
# Native ARM64 -> x86 translation, on x86_64 Linux:
cargo run --release -- run modules/sable/fixtures/bin/hello.macho jit
cargo run --release -- bench modules/sable/fixtures/bin/compute.macho 9
```

Requires Rust 1.93.1 or newer. The checked-in Mach-O files contain only our original
assembly/C/Objective-C and linker metadata. Neither Apple SDKs nor runtime libraries are needed
to build Sable or run these probes. See [fixture provenance](modules/sable/fixtures/README.md).

- [Building iOS apps on Linux](docs/build.md)
- [Technical premise and primary sources](docs/research.md)
- [Loader, translation and Darwin design](docs/architecture.md)
- [Milestones and benchmark gates](docs/roadmap.md)
- [Real app interaction and GPU benchmark gates](docs/app-benchmarks.md)
- [Static protocol registration, names and direct conformance](docs/protocols.md)
- [Checked superclass lookup and Super2 execution](docs/super.md)
- [Original framework constant strings and guest byte reads](docs/strings.md)
- [Ordinary ARC ownership, guest uppercase and execution receipts](evidence/ownership/RESULTS.md)
- [Q payload layouts, guest getters/setters and allocation boundaries](docs/payload.md)
- [Fixed-layout guest instances, pointer methods and lifetime](docs/instances.md)
- [Static scalar Objective-C2 registration and method execution](docs/objc.md)
- [Scalar Darwin TLS contract and runtime checks](docs/tls.md)
- [Sandbox containment and efficiency design](docs/sandbox-design.md)
- [150 concurrent CPU microVMs, resource measurements and failed attempts](evidence/density/RESULTS.md)
- [Recorded native app reference, explicitly separate from Sable](evidence/recordings/README.md)
- [First native app tests and AWS graphics observations](evidence/app-readiness/RESULTS.md)
- [Reproduce the AWS Linux check](docs/aws.md)
- [Observed Linux and native Apple execution](evidence/README.md)
- [Scalar CPU validation and QEMU benchmark](evidence/s1/RESULTS.md)
- [Dynamic linking, reusable execution and the latest hill climb](evidence/s2/RESULTS.md)
- [Licensing](LICENSING.md)

The goal is 2–4× better completed app workflows per dollar at matched correctness
and latency. That is a target to test. An arithmetic translator speedup is not
evidence that we have reached it.
