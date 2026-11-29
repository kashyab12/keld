# Native ARM64 backend: parity and speed

Native = guest ARM64 code run directly on the host CPU ([design](../../docs/native-arm.md)).
Interp = Sable's reference interpreter. Times are wall time per FirstFrame frame
(500 scripted taps, startup subtracted, SHA-256 off) and per complete hfa run
(median of 51 runs from a reused `Prepared`). Every native run asserted equality
with the interpreter: frame hashes, stdout/stderr, exit status, syscall count,
final registers and final guest memory, including the ownership and object
ledgers. The budget counter is the one exception.

## AWS Graviton4: c8g.xlarge

- 4 vCPU Neoverse-V2, 8 GiB, 4 KiB pages, Ubuntu 24.04 arm64, us-east-1.
  On-demand price $0.15952/h.
- Two runs, each launched with a 55-minute self-terminate timer and terminated
  by `aws-fleet.py cleanup` after about 5–10 minutes. Cleanup verified
  0 instances, volumes, security groups and key pairs each time.
- The first run (2026-11-29T19:46Z, commit f740e09) gave the same FirstFrame
  and hfa numbers within 3%. The table below is the second run, after merging
  the lifecycle main and moving dealloc returns onto a stub (commit aae7187).
- FirstFrame, the lifecycle churn client and hfa were rebuilt on the host from
  source with Ubuntu clang 18.1.3 and rust-lld. No Mach-O left the Mac.

| Workload | Interp | Native | Speedup |
|---|---|---|---|
| FirstFrame-Os (LLVM build), ms/frame, 3 reps | 1.426 / 1.409 / 1.422 | 0.0495 / 0.0489 / 0.0486 | 29× |
| FirstFrame-O0 (LLVM build), ms/frame, 3 reps | 1.419 / 1.440 / 1.433 | 0.0574 / 0.0567 / 0.0577 | 25× |
| hfa -O0, ms/run (464,804 interp instructions) | 4.560 | 0.140 | 33× |
| hfa -Os, ms/run | 1.253 | 0.104 | 12× |
| churn-1000000 (95M guest instructions, 9M Sable services), ms, 3 reps | 4087 / 4340 / 4114 | 4191 / 4192 / 4205 | 1.0× |

churn is service-bound: its guest instructions cost almost nothing natively,
and both engines spend their time in the same Rust ownership and arena code.

Other checks on the same host:
- `check-fp.sh`: byte-exact for interp and native at O0 and Os.
- `firstframe-driver.py`: 4 random taps per app and engine. Frame 1 and the
  blue/green frame 2 match the SDK build's hashes recorded on the Mac. The
  no-input, malformed, forged-framebuffer and missing-export controls rejected
  as expected.
- Seccomp self-test: `sable: seccomp denied syscall 34`, exit 159.

Raw data: [graviton4-c8g.xlarge/](graviton4-c8g.xlarge/).

hfa's native time is mostly fixed per-run cost: copying in the writable regions,
including the 1 MiB stack, and arming the timer.

## Local: Linux arm64 in Docker (OrbStack) on Apple Silicon

Native arm64, no Rosetta: 14 vCPU, kernel 7.0 (OrbStack), 4 KiB pages, rustc
1.100. This is a shared laptop, so expect noise.

| Workload | Interp | Native | Speedup |
|---|---|---|---|
| FirstFrame-Os (SDK build), ms/frame, 3 reps | 0.958 / 0.935 / 0.922 | 0.0379 / 0.0384 / 0.0380 | 24× |
| FirstFrame-Os (LLVM build), ms/frame, 3 reps | 0.946 / 1.276 / 1.249 | 0.347* / 0.0532 / 0.0391 | 24–32× |
| hfa -O0, ms/run | 5.68 | 0.120 | 47× |
| hfa -Os, ms/run | 1.31 | 0.182 | 7× |

\* An outlier under host load.

Raw data: [local-orbstack-arm64/](local-orbstack-arm64/).

Parity tests: `SABLE_FIRSTFRAME_DIR=artifacts/firstframe SABLE_REQUIRE_FIRSTFRAME=1 cargo test --release`
passes, with 10 native tests:
- every committed fixture (more than 150 binaries: hello, hfa, ownership,
  strings, objc, super, protocols, instances, payload, TLS, initializers,
  dynamic/chained), each run twice from one `Prepared`;
- hfa byte-exact;
- ownership, all 8 variants;
- lifecycle nested deallocs and 1M-object arena churn through the continuation stack;
- FirstFrame: the committed SDK-free build, plus local SDK and LLVM builds at O0 and Os, with 13 frames each;
- x18 and flag round-trips through traps;
- fault and unsupported-word rejection;
- CPU-time preemption;
- the seccomp kill.
