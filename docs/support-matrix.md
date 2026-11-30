# Support matrix

What Sable's product layer does today, per runtime and host. Anything marked
"not yet" returns `not_supported` (HTTP 501, CLI exit 3, MCP `isError` with a
`not_supported:` prefix) with the reason. Sable never fakes it. `GET /v1/info` and each
device's `capabilities` report this table at run time.

## Runtimes

| Runtime | What it is | Apps it runs | Hosts |
|---|---|---|---|
| `sable-profile` (built in) | Sable's original UIKit, Foundation, libobjc and libSystem providers ([firstframe.md](firstframe.md)) | apps that use only that UIKit subset: FirstFrame | every host |
| `ios-simulator` (imported) | Apple's iOS Simulator runtime, imported from your own Xcode install, plus Sable's agent ([real-runtime.md](real-runtime.md)) | unmodified arm64 simulator builds: UIKit and SwiftUI | Linux arm64 |

An imported runtime needs Sable's agent (`modules/sable/agent`, built for the
simulator) for frames and input. On a Mac `sable runtime import` builds it
with Xcode and copies every iPhone and iPad device type from
`/Library/Developer/CoreSimulator/Profiles/DeviceTypes`. On Linux, pass
`--agent DYLIB` (built on a Mac with `scripts/build-sim-agent.sh`) and
`--device-type` with one `NAME.simdevicetype` or that whole directory
(`sable devicetype import DIR` adds more later). Without the agent, apps run
headless: launch and logs only.

## Device types

`sable device create --type 'iPhone 17 Pro' --runtime 'iOS 27.2'` (MCP
`start_phone {device, ios}`) picks any imported type the runtime supports,
going by the type's own minimum and maximum iOS versions. The screen size, scale
and corner radius come from the type. Safe areas and the status bar are set
per class (Dynamic Island, notch, home button, iPad): measured on iPhone 18
Pro, and taken from Apple's published values for the others. So on
other types an app's layout margins can be a few points off the Simulator's.
The `sable-profile` runtime has one fixed 390x844 screen and takes no type.

Every screenshot, stream and the viewer can draw the phone in its device frame
(Sable's own vector art: body, buttons, Dynamic Island, notch or home button)
with Show Touches circles. See [api.md](api.md#device-frames-and-touches).

## Operations

| Operation | sable-profile | ios-simulator with the agent (Linux arm64) |
|---|---|---|
| device create / boot / shutdown / rm | yes | yes |
| app install (.app, .zip, .ipa) | yes | yes |
| app launch / terminate | yes | yes; first frame in 6–25 s |
| logs | yes | yes |
| screenshot (PNG, JPEG, raw BGRA; in points) | yes, 390x844 | yes, the device type's screen (402x874 points on iPhone 18 Pro), rendered at its scale or `--scale 1` |
| device frame and touch circles on screenshots, streams, viewer | yes (a generic phone) | yes, drawn per device type |
| stream: MJPEG, WebSocket | yes | yes |
| tap | yes (touch began/ended) | yes |
| long press | yes | yes |
| swipe / drag | not yet: no touch moves | yes, without momentum: the finger eases out and rests before lifting, because a fling's deceleration stalls the app's update cycle under Sable |
| pinch (two fingers) | not yet | yes |
| type text | not yet: no keyboard | yes, printable ASCII, tab and newline on a US layout. Keys take UIKit's hardware-keyboard path; the text reaches the first responder through UIKeyInput. No autocorrect, prediction or IME: the keyboard's input manager runs in an InputUI process Sable does not have |
| press key (return, delete, escape, tab, arrows, characters) | not yet | yes |
| home, lock | not yet | yes: the app's scene moves to the background; lock again (or launch the app) to return |
| volume buttons | not yet | not yet: no system volume service |
| rotate | not yet | not yet: the real runtime renders portrait frames only |
| open URL | not yet | not yet: needs LaunchServices and SpringBoard |
| the software keyboard in frames | n/a | not drawn: the keyboard UI belongs to InputUI |
| stream: H.264 | not yet (planned) | not yet (planned) |

On other hosts an imported runtime can be created and installed to, but not
launched.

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
  HTTP API, MCP, WebSocket, MJPEG, the CLI, bundle validation, launch failures,
  runtime import, device types (import, version checks, `--type`) and framed
  screenshots with touches.
- Fresh agents on real apps, lab Graviton: two rounds of three agents each,
  given only AGENTS.md, llms.txt and the tool. Each installed Sable, imported
  the runtime, made an iPhone 17 Pro, drove SandboxDemo and InputLab and fixed
  a broken app, in 225–401 s, with friction fixed between rounds
  ([evidence](../evidence/lab/2026-11-30-agent-experience.md)).
- Device frames and types against iOS 27.2 in linux/arm64 Docker, with all 89
  Xcode device types imported: iPhone 17 Pro (Dynamic Island), iPhone 11
  (notch) and iPhone SE 3rd generation (home button) running SandboxDemo and
  InputLab at once, framed in the viewer, the dashboard and screenshots, with
  taps and typing landing where the touch circles show.
- The container image runs unprivileged (uid 10001, `--cap-drop ALL`,
  `no-new-privileges`) on linux/arm64 (native engine) and linux/amd64 (jit; on
  this Mac that was under Rosetta).
- Real runtime input, iOS 27.2 in linux/arm64 Docker, compared with the real
  Simulator. The same input script ran on both sides; on the Simulator it was
  replayed inside the app through the same `_enqueueHIDEvent:` path.
  - InputLab (`fixtures/sim/apps/InputLab`, original) logged the same events on
    both: editing began, each character of "hi sable", return, scroll drag, pan
    (dx 70 vs 72), long press, pinch to 1.59x, double tap.
  - Frames after focus, typing and return match the Simulator at 99.62%,
    99.93% and 99.97% of pixels in the content above the keyboard. The card
    region after drag, long press, pinch and double tap matches at 99.4–99.7%.
  - The one difference: the Simulator's scroll decelerated to y=376, while
    Sable stopped at y=140 (no momentum).
  - Home and lock under Sable gave InputLab the same lifecycle as switching
    apps on the Simulator: resign active and background, then foreground and
    active.
  - SandboxDemo: a tap on "+" through sabled changes the screen. Its tab bar
    does not switch tabs yet: the app spins in PrototypeTools after a tab
    touch (reported to the real-runtime work).
- `tests/real_input.rs` (gated on Apple files, runs in linux/arm64 Docker)
  drives SandboxDemo and InputLab through sabled with everything above, plus
  the not_supported answers for volume and rotation.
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
