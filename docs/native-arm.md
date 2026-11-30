# Native ARM64 execution on Linux arm64

`sable run FILE native` (or `Prepared::with_engine(image, Engine::Native)`) runs
guest ARM64 code directly on an ARM64 Linux host (Graviton, or arm64 Docker on
Apple Silicon; never Rosetta). The interpreter is still the reference, and every
instruction the host cannot run with the reference semantics goes to it.
Code: `modules/sable/src/native/`. Evidence: [evidence/native-arm](../evidence/native-arm/RESULTS.md).

## Mapping

Every region of a run (linked image segments at their linked or slid addresses,
the 1 MiB stack, TLS and the object arena) is mapped at its guest address with
`MAP_FIXED_NOREPLACE`, so the mapping never replaces a host mapping. W^X is kept:
code is RX, constants R, data RW, and W+X segments are refused. Regions that would
share a 4 KiB host page are refused (Mach-O segments are 16 KiB aligned, so this
holds on 4 KiB hosts). Immutable bytes are copied once per
`Prepared`; writable bytes are copied in at the start of each run and copied
back into `Memory` when it finishes, so `Outcome` compares byte-for-byte with
the interpreter's. While a run is active, `Memory::read`/`write` use the
identity-mapped pages, so Rust services and guest code see the same bytes.

## Rewritten instructions

At load, each word in the executable ranges is classified with the
interpreter's own decoder (`native/scan.rs`). Words the host runs directly are
those the interpreter decodes, minus the following:

| Trapped | Why |
|---|---|
| `svc` (Darwin `svc #0x80` with the number in x16, and Sable's provider service immediates) | Linux would treat them as Linux syscalls. The trap runs the same `syscall`/ObjC/ownership/UI/TLS service code as `interp`. The origin checks still apply because the interpreter executes the original word at its original PC. |
| MRS/MSR FPCR, FPSR | The reference models FPCR = 0 only (writes are checked). |
| Any instruction naming x18 | x18 holds the native context pointer while guest code runs. Darwin reserves x18 as the platform register, so compiled code never uses it; the fixture runtimes that save it get the interpreter's shadow value. |
| Anything outside the reference subset | Examples: MRS TPIDRRO_EL0 (Darwin TLS; Linux would read TPIDR_EL0), MRS/MSR TPIDR_EL0, other system registers, DC/IC, hints other than NOP (PAC, BTI), exclusives, BRK/HVC/UDF. The interpreter rejects them with its own error. All of FirstFrame's are `brk #1` compiler traps. |

Words that a guest literal load reads are data and are never rewritten.

Each trapped site becomes `b stub`. The stub runs `stp x29, x30, [x18]`, loads
the site PC and jumps to `sable_native_trap_exit`, which saves X0–X30, SP, NZCV,
FPCR, FPSR and V0–V31 into the shared `Cpu` and restores the host's
callee-saved state. Rust then single-steps the original word with the
interpreter and re-enters through a resume stub (`ldr x30, [x18]; b target`).
The stubs sit in RX pages within branch range of the code. Resume stubs for new
targets are created lazily with an RW→RX flip.

FirstFrame (SDK build, lifecycle providers) has 83 `svc` sites and 124 `brk #1` sites; the LLVM build has one `brk`. A whole FirstFrame run steps
about 150 instructions in the interpreter; everything else runs natively.

## Faults, sentinels, budget

Signals that guest code raises (SIGSEGV, SIGBUS, SIGILL, SIGFPE, SIGTRAP) are
turned into exits with the precise register state. Faults outside guest code are
passed to the previous handler. A return to `CALL_RETURN` (non-canonical, once
per initializer and main) arrives as an instruction-fetch fault at that PC.
The dealloc continuation's `ownership::RETURN` is a canonical address that the
image is refused from covering. Native maps a trap stub there, so each dealloc
`ret` is an ordinary 85 ns exit instead of a ~2.5 µs signal. The PC then
matches the continuation stack's `active_return` in `drive` exactly as it does
in `interp`, including nested deallocs.

Native mode does not count instructions. The budget is 10 ns of guest time per
budgeted instruction, with a 50 ms floor, measured with the EL0 counter
(`CNTVCT_EL0`) on every entry and exit. A thread CPU-time timer
(`timer_create(CLOCK_THREAD_CPUTIME_ID)`) is the backstop for guest loops that
never trap. When it fires, the run fails only if the measured guest time is
over the limit; otherwise the timer is re-armed for the remainder. Sable's Rust
service time is therefore not billed, matching the interpreter, which counts
only guest instructions. When the limit is reached inside guest code, the guest
is redirected to an exit; a tick that lands in host code marks the run, and the
next entry checks it. The error is `instruction budget exhausted (native: thread
CPU-time limit)`, and `Cpu::remaining` only counts the interpreter-stepped
instructions. Parity tests therefore compare everything except `remaining`.

## Isolation

Each guest runs in its own process: the CLI runs one guest, and a process-wide
lock prevents two native images from being mapped in one process. Guest code
cannot make a syscall itself, because every `svc` is rewritten. After setup
(linking, mapping, opening the UI input) and before guest code runs, the CLI
confines the process (`native/sandbox.rs`, `confine/`): Landlock limits it to
its frames directory, the host's code is sealed with mseal, and a seccomp-BPF
allowlist (`confine::policy::profile`) allows only what the Rust host runtime
needs: file I/O for the frame files, memory management (never W+X)
including `mprotect` for resume stubs, signals, the CPU-time timer and exit.
Guest code that branches into glibc's `syscall()` meets the same list. Any
other syscall raises SIGSYS and the process exits with status 159
(`SABLE_SECCOMP=selftest` checks this; `tests/sandbox.rs` runs an exploit
fixture). `SABLE_SECCOMP=off` disables the filter for debugging. `interp` runs
get the same confinement, and so do x86-64 `interp`, `jit` and `xjit` runs
(x86-64 numbers; nothing may become executable after the translators' code
caches exist). Inside an arm64 microVM,
the guest kernel needs `CONFIG_SECCOMP_FILTER`. If it is missing, the run fails
closed.

## Running

```sh
cargo run --release -- run modules/sable/fixtures/bin/hello.macho native
SABLE_FIRSTFRAME_DIR=artifacts/firstframe SABLE_REQUIRE_FIRSTFRAME=1 cargo test --release --test native
python3 scripts/firstframe-driver.py --engine native
bash scripts/check-fp.sh                      # adds native on Linux arm64
cargo run --release --example firstframe_bench -- DIR 500
cargo run --release --example native_bench -- artifacts/fp/hfa-O0.macho --main --lib artifacts/fp/libsable_system.dylib
# Graviton: python3 scripts/fleet/aws-fleet.py launch --type c8g.xlarge --arch arm64 --minutes 55
#           ... push, ssh 'cd sable && FRAME1=.. FRAME_BLUE=.. FRAME_GREEN=.. bash scripts/fleet/native-arm.sh', cleanup
```

## Limits

- Linux arm64 with 4 KiB pages only (the mapper uses 4 KiB granularity; 16 KiB
  and 64 KiB-page kernels fail at mapping time).
- Service-bound programs gain little: each Sable service is a trap (~85 ns
  round trip) plus the same Rust service code the interpreter runs. Lifecycle
  churn (1M allocations, 9M services) runs at interpreter speed.
- Not a security boundary for hostile guests. Native code can branch to any
  executable host address and read any readable host page. The process
  sandbox bounds the damage ([security.md](security.md)); the interpreter's
  per-access checks do not apply to natively executed loads and stores.
- A data word inside `__text` that is not a literal-load target, and that
  happens to decode as a trapped instruction, would be rewritten.
- The full `tests/native.rs` suite has run only in local arm64 Docker, because
  the committed Mach-O fixtures are not shipped to EC2. On Graviton, parity was
  checked with the hfa byte-exact check, the FirstFrame driver's frame hashes
  and negative controls, and the benches' full-outcome assertions.
