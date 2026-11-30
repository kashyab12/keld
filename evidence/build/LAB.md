# sable build on the lab: Graviton vs Xcode on an EC2 Mac (2026-11-30)

Linux: `graviton-clean`, c8g.4xlarge (Graviton4, 16 vCPU, 32 GB), Ubuntu 24.04, a volume that
has never held a macOS file. The sable-build image was built on the box from `sable-build`
(45b902c); the SDK was imported from a partial Xcode.app (the iPhoneSimulator SDK and the
toolchain's iOS-simulator Swift and clang libraries, copied from the Mac host over the VPC;
macOS binaries removed); the iOS 27.2 runtime (24B8117) was imported by reference. Another Fin's
app was running on the box (about one core busy).

Mac: mac-m4.metal (M4, 10 cores, 24 GB), Xcode 27.2, `xcodebuild -sdk iphonesimulator
-destination 'generic/platform=iOS Simulator' ARCHS=arm64`. Started once the 1-minute load
was below 4; another Fin's Simulator benchmark had just finished (15-minute load still high).

- cold: first build with no derived data (sable: also no SDK module cache; Xcode uses the
  prebuilt SDK modules it ships, which an open-source compiler cannot load)
- clean: `sable build --clean` / `xcodebuild clean build`; both rebuild Swift packages and keep
  their checkouts and the SDK module cache. Mean of two runs.
- incremental: touch one Swift source, build. Mean of two runs.

| Project | sable cold | Xcode cold | sable clean | Xcode clean | sable incremental | Xcode incremental |
|---|---|---|---|---|---|---|
| UIKitTemplate | 65.3s | 26.0s | 0.64s | 1.6s | 0.60s | 1.0s |
| SwiftUITemplate | 65.4s | 4.1s | 0.57s | 1.6s | 0.48s | 1.0s |
| Hackers | 175.5s | 23.7s | 15.2s | 10.5s | 1.33s | 2.4s |
| SimpleLogin | 185.9s | 27.1s | 30.5s | 11.8s | 2.45s | 2.3s |

sable times include `docker exec` (about 0.1 s). Xcode's UIKitTemplate cold time includes its
first-run setup on that host; SwiftUITemplate ran right after it.

## build_and_run over MCP (same box)

One `tools/call build_and_run {path[, scheme]}` per project through `sable mcp`: build, install,
launch on the iOS 27.2 runtime (iPhone 17 Pro device type), screenshot returned.

| Project | Result | Build inside the call | Whole call |
|---|---|---|---|
| UIKitTemplate | running, screenshot (402x874) | 63.6s (cold module cache) | 74.1s |
| SwiftUITemplate | running, screenshot | 0.5s | 1.2s |
| Hackers | running, screenshot ("Top" feed loading) | 110.2s (first build) | 114.4s |
| SimpleLogin | running, screenshot (launch screen with logo) | 64.6s (first build) | 67.1s |
| SwiftDataTemplate | built and installed; the app exits at launch: SQLite cannot open its store under Sable (SQLITE_CANTOPEN on `default.store`, a 0-byte file is created). The same build runs on Apple's Simulator identical to Xcode's | 61s (first build) | 67.2s |

## After prebuilt SDK modules and the build-time fixes (dedicated box, 2026-11-30)

`graviton-clean-build`, a dedicated c8g.4xlarge (nothing else running), sable-build at the
commit in the report. "first" is the first build of the project right after `sable sdk import`:
prebuilt SDK modules present, the module cache as the import left it, no derived data. The
import's one-time module compile took 56.8 s (263 of 266 modules, 16 jobs). Clean and
incremental: mean of two runs. Xcode columns are the EC2 Mac runs above.

| Project | sable first | Xcode cold | sable clean | Xcode clean | sable incremental | Xcode incremental |
|---|---|---|---|---|---|---|
| UIKitTemplate | 4.5s | 26.0s | 0.55s | 1.6s | 0.45s | 1.0s |
| SwiftUITemplate | 4.6s | 4.1s | 0.50s | 1.6s | 0.42s | 1.0s |
| Hackers | 28.7s | 23.7s | 13.6s | 10.5s | 1.2s | 2.4s |
| SimpleLogin | 32.4s | 27.1s | 14.4s | 11.8s | 2.2s | 2.3s |
| SwiftDataTemplate | 4.8s | - | - | - | - | - |

SimpleLogin clean build, phase by phase (`sable build --clean -v` with timestamps): before,
Swift packages 8.7 s, three asset catalog compiles 5.2-5.4 s each, Swift and link about 4 s
(31.9 s). After: packages 4.6 s (whole-module, mostly remote graph), asset catalogs 1.6 s and
1.8 s (parallel renditions; the second extension reuses the first's catalog), Swift and link
about 6 s (14.3 s).

Package graph builds alone (`swift build` of the generated wrapper, packages removed first):

| Mode | Hackers (4 local packages) | SimpleLogin (8 remote + 1 local) |
|---|---|---|
| per file (SwiftPM default, -j 16) | 11.3s, 100 CPU-s | 9.8s, 140 CPU-s |
| `-driver-batch-count 4` | 15.8s | 5.5s |
| whole-module, `-num-threads 8` | 22.9s, 44 CPU-s | 4.5s, 28 CPU-s |

build_and_run over MCP after these changes (warm): UIKitTemplate 10.5 s, SwiftUITemplate
1.0 s, Hackers 4.4 s, SimpleLogin 4.3 s; all four running with a screenshot.
