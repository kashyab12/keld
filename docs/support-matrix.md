# Support matrix

What Sable's product layer does today, per runtime and host. Anything marked
"not yet" returns `not_supported` (HTTP 501, CLI exit 3, MCP `isError` with a
`not_supported:` prefix) with the reason. Sable never fakes it. `GET /v1/info` and each
device's `capabilities` report this table at run time.

## Runtimes

| Runtime | What it is | Apps it runs | Hosts |
|---|---|---|---|
| `sable-profile` (built in) | Sable's original UIKit, Foundation, libobjc and libSystem providers ([firstframe.md](firstframe.md)) | apps that use only that UIKit subset: FirstFrame | every host |
| `ios-simulator` (imported) | Apple's iOS Simulator runtime, which you import from your own Xcode install ([real-runtime.md](real-runtime.md)) | unmodified arm64 simulator builds | Linux arm64 |

## Operations

| Operation | sable-profile | ios-simulator on Linux arm64 | ios-simulator elsewhere |
|---|---|---|---|
| device create / boot / shutdown / rm | yes | yes | create only (boot: not yet) |
| app install (.app, .zip, .ipa) | yes | yes | yes |
| app launch / terminate | yes | yes: the app reaches `UIApplicationMain`'s run loop | not yet |
| logs | yes | yes | not yet |
| screenshot (PNG, JPEG, raw BGRA; in points) | yes | not yet: no frame is rendered | not yet |
| tap, long press | yes (touch began/ended) | not yet | not yet |
| swipe / drag | not yet: the profile has no touch-moved events | not yet | not yet |
| type text, press key | not yet: no keyboard | not yet | not yet |
| hardware buttons (home, lock, volume) | not yet: no home screen | not yet | not yet |
| open URL | not yet | not yet | not yet |
| stream: MJPEG, WebSocket (JPEG/PNG frames) | yes | not yet | not yet |
| stream: H.264 | not yet (planned) | not yet | not yet |

## Engines (sable-profile)

| Host | Engines | Default |
|---|---|---|
| Linux arm64 (Graviton, arm64 containers) | interp, native | native |
| Linux x86_64 | interp, jit | jit |
| macOS, others | interp | interp |

## Checked

- `cargo test -p sable --test dx`: on macOS arm64 (interp) and on linux/arm64
  Docker (native). FirstFrame is launched through the daemon, its screens are
  checked pixel by pixel (red, then blue, then green), and the test covers the
  HTTP API, MCP, WebSocket, MJPEG, the CLI, bundle validation, launch failures
  and runtime import.
- The container image runs unprivileged (uid 10001, `--cap-drop ALL`,
  `no-new-privileges`) on linux/arm64 (native engine) and linux/amd64 (jit; on
  this Mac that was under Rosetta).
- Apple's iOS 27.2 runtime, imported with `--reference` into the arm64
  container: the Xcode-template UIKit app launches and stays in its run loop.
  Screenshot and tap return `not_supported`.
- Cold start in a clean `debian:bookworm-slim` arm64 container took 128 s:
  `scripts/install.sh` (apt, rustup, build) 125 s, then `sable demo`,
  screenshot, tap and screenshot, each under 130 ms.
- Apple's iOS 27.2 runtime was imported three ways in linux/arm64 Docker, and
  UIKitTemplate launched to its run loop from each: `--reference` (instant);
  copy (16.6 GB, 227 s); and from a genuine-format `.xip` (xar + pbzx + odc
  cpio, 7.6 GB, 95 s) with no xar, pbzx or cpio installed. That `.xip` was
  packed on this Mac by `scripts/make-xip.py` from the installed runtime,
  because no Xcode `.xip` was at hand. Apple's signature is not checked.
- The parsers are fuzzed ([security.md](security.md)).

## Limits

- One foreground app per device. Launching an app replaces the one running.
- Profile screen is fixed: 390x844 points at scale 1. Roughly 240 object
  allocations per run ([firstframe.md](firstframe.md)).
- Frames reach the daemon through the shared-memory ring (`/dev/shm` on Linux).
  The daemon reads the newest slot, so a reader that falls far behind skips
  frames instead of queueing them.
- `.xip` import needs `xz`. Xcode 15 and later do not bundle a runtime, so
  import the downloaded `.simruntime` instead. A runtime `.dmg` must be mounted
  first.
- The daemon is not a security boundary for hostile apps. It listens on
  loopback by default and refuses any other address without a bearer token.
