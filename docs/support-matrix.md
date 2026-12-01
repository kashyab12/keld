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
On the real runtime frames include the status bar, UIKit's own drawn as the
Simulator shows it for the type (split around the Dynamic Island, the classic
bar on home-button phones, the iPad's), with the island's exclusion area from
SpringBoard's own metrics; like Simulator and device screenshots they leave
out the home indicator and the island itself.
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
| rotate | not yet | yes: portrait and both landscapes; frames turn with the app (wider than tall in landscape) and taps use the turned screen's points. Upside down only where the app allows it |
| open URL | not yet | not yet: needs LaunchServices and SpringBoard |
| the software keyboard in frames | n/a | visible by default when a field requests it. Its keys accept taps. Hardware mode hides it on the next app launch. |
| network: URLSession, Network.framework, getaddrinfo | n/a | yes, HTTP and HTTPS. sabled phones get the internet without the host's private, link-local and metadata addresses (`SABLE_PHONE_NETWORK=on`, the default; `open` allows them, `loopback` and `off` close it). Certificates are checked by the runtime's own trustd, run as a separate Sable process ([daemons.md](daemons.md)) |
| stream: H.264 | not yet (planned) | not yet (planned) |

On other hosts an imported runtime can be created and installed to, but not
launched.

## Engines (sable-profile)

| Host | Engines | Default |
|---|---|---|
| Linux arm64 (Graviton, arm64 containers) | interp, native | native |
| Linux x86_64 | interp, jit | jit |
| macOS, others | interp | interp |

## Runtime versions

The five arm64 iOS Simulator builds in the 2026-11-29 run were tested
with `scripts/version-matrix.sh` (the Mac's real Simulator against Sable in
linux/arm64 Docker, OrbStack, M3 Max; raw rows in
[evidence/versions](../evidence/versions)). Each row ran:

- milestone 1: `scripts/real-runtime.sh` (the Foundation tools print exactly
  what the real Simulator prints)
- UIKitTemplate and SandboxDemo with the agent: the first frame and the frame
  after one tap on SandboxDemo's "+", each compared per pixel with a real
  Simulator screenshot of the same device type, below the status bar (and,
  for SandboxDemo, above its floating tab bar)

| Runtime (build) | Device type | Milestone 1 | UIKitTemplate frame | SandboxDemo frame | SandboxDemo tap | Result |
|---|---|---|---|---|---|---|
| iOS 27.2 (24B8117) | iPhone 15 Pro | pass | 100% identical | 99.84% identical, 99.93% within 8 | counter 0 to 1 on both; after-tap frames 99.83% identical | pass |
| iOS 27.2 (24B91016s, iPhone Duo runtime) | iPhone Duo | pass | 98.86% identical¹ | 95.48% identical¹ | counter 0 to 1 on both | pass |
| iOS 27.1 (24A94425, iPhone Duo runtime) | iPhone Duo | pass | 98.86% identical¹ | 95.49% identical¹ | counter 0 to 1 on both | pass |
| iOS 27.0 (24A434) | iPhone 15 Pro | pass | 100% identical | 99.84% identical, 99.93% within 8 | counter 0 to 1 on both | pass |
| iOS 26.5 (23F73) | iPhone 15 Pro | pass | 100% identical | 96.91% identical, 99.93% within 8² | counter 0 to 1 on both | pass |
| iOS 26.0–26.4.1, 27.3 betas | | | | | | not run: see below |
| iOS 18.x, 17.x | | | | | | not run: see below |

¹ The iPhone Duo puts the status bar and SandboxDemo's tab bar in a column
on the right edge. All the differences are there: SpringBoard's status bar,
which is not part of an app's frame, and the tab bar's glass, which Sable
does not render. The app content matches.
² The iOS 26 Simulator fades the bottom 35 pt above the tab bar to grey
(250–254); Sable draws it white (glass/backdrop, not rendered).

A second iOS 26.5 build, 23F77, shares a CoreSimulator identifier with
23F73. Select its explicit runtime bundle when creating a device, then read
`SIMULATOR_RUNTIME_BUILD_VERSION` from the booted guest. The EC2 run compares
both an iPhone and an iPad to the matching native build. See the
[23F77 qualification and build coverage](../evidence/versions/2026-12-01-qualification.md).

After merging Sable's own libsystem (main ae4a67d), `scripts/real-runtime.sh`
passed again for all five runtimes, with its default app frames: the
reference frames with Apple's host libraries, then `real_runtime` (3 tests)
and `zygote` (2 tests) with Sable's libsystem and no macOS files
(`SABLE_REQUIRE_NO_MACOS=1`).

Through sabled, on the lab's clean Graviton (c8g.4xlarge, no macOS files,
2026-11-30, [evidence](../evidence/versions/2026-11-30-graviton-sabled.txt)):
all five runtimes imported by reference (iOS 26.5 with its Mac-built dyld
cache), then `sable run SandboxDemo.app --runtime ... --type ...`, a
screenshot and a tap on "+" for each. Every tap changed the screen and every
selection chose the runtime asked for, including `iOS 27.2` with `--type
'iPhone Duo'` → 24B91016s and `iOS 27.2` with `--type 'iPhone 15 Pro'` → 24B8117.

`tests/real_input.rs` (typing, return, drag, long press, pinch, double tap, home
and lock through sabled), on the Mac in linux/arm64 Docker, with Sable's
libsystem:

| Runtime | real_input |
|---|---|
| iOS 26.5, 27.0, 27.2 (iPhone 15 Pro); 27.1, 27.2 24B91016s (iPhone Duo) | pass (2026-11-30, with the sandbox on: real_runtime, real_input, zygote 3/3, sandbox 5/5) |

Two keyboard behaviours the agent now handles, both found in these runs:

- Dictation: there is no assistant daemon under Sable. UIKit's keyboard dock
  re-asked AssistantServices for dictation availability from inside its own
  availability-changed callback, and once those callbacks were delivered the
  main queue never drained after a text field was focused. This hit 26.5,
  27.0 and 27.2 and was found with perf on the lab Graviton. The agent says
  dictation is not functional and ignores the availability-changed callbacks.
- Focusing FlowLab's field moves it from y=806 to y=505 on iOS 26.5 and
  y=512 on iOS 27.2, matching the Simulator on each device. Tapping Return
  submits the field and moves it back to y=806. Tapping H and I in the
  empty field submits `Hi` on both Sable and the Simulator.

Open, found in these runs:

- An intermittent libdispatch crash on every version under load: "BUG IN
  LIBDISPATCH: Invalid wlh state" (`_dispatch_queue_drain_try_lock_wlh`): a
  workloop servicer started for a queue that was no longer enqueued, so the
  thread request Sable's workloop emulation (`kq.rs`) delivered was stale.
  Seen as SIGTRAP (exit 133) at launch or while typing, in roughly 1 of 10 app
  runs on the loaded Mac. Not fixed.

Launch times in these runs were 1.5–13 s to the first frame. The Mac was
shared, with load averages of 150–1,000, so they say nothing about speed.

Not run:

- iOS 18 and 17: Xcode 27.2 no longer serves them. `xcodebuild
  -downloadPlatform iOS -buildVersion 18.6` (and 17.5, arm64 or universal)
  answers "not available", on this Mac and on the lab's EC2 Mac
  (`mac-m4.metal`, macOS 26.7.3, which has only Xcode 27.2). Apple's iOS 17.5
  `.dmg` and every older Xcode download need an Apple Developer sign-in, and
  Apple's MobileAsset catalog for simulator runtimes refuses anonymous
  requests (403). Running them needs a person signed in to fetch an older Xcode
  (not tried: whether one still serves them) or the runtime images.
- iOS 27.3 betas: the index lists 27.3 beta 2 (24C5049d), but Xcode 27.2
  answers "not available"; it probably needs the matching beta Xcode.
- iOS 26.0 to 26.4.1 and the 27.x betas were not downloaded. They are left
  out of the tested set.

`sable sim` refuses any runtime outside this table (by major.minor version:
26.5, 27.0, 27.1, 27.2) unless `SABLE_ALLOW_UNTESTED_RUNTIME=1` is set.
Selecting by version (`--runtime 'iOS 27.2'`, MCP `ios: "27.2"`) picks the
general runtime; the iPhone Duo runtimes are chosen only for the iPhone Duo
device type. iOS 26 runtimes need the dyld shared cache that CoreSimulator built on the Mac.
`sable runtime import` finds it on a Mac, or takes `--dyld-cache DIR`. How each
version difference is handled: [real-runtime.md](real-runtime.md#runtime-versions).

### Qualifying a new runtime

On a Mac with Docker, once the runtime is installed (`xcodebuild
-downloadPlatform iOS -buildVersion 27.3`):

```sh
scripts/qualify-runtime.sh 27.3 OUT --baseline ROW_OF_A_TESTED_RUNTIME
```

It creates its own device, checks the agent's selectors against the runtime,
runs this matrix's row (milestone 1, both apps, frames, a tap) with
`SABLE_ALLOW_UNTESTED_RUNTIME=1`, runs the input and rotation tests through
sabled in Linux arm64 Docker, and writes `OUT/report.md`. That is either
PASS or the first divergence: a guest crash, an agent exception or failed
probe, a failed input test, or missing frames or taps, with symbolized context
for guest crashes. The report lists newly observed unimplemented calls as
notes. On PASS, add the version to
`loader::TESTED` and a row here. `scripts/lab/versions_remote.sh` then checks
every runtime under `/lab/apple` through sabled on a lab box.

## App compatibility

Built with `sable build` on Linux (no Mac in the build), run through sabled on
a clean c8g Graviton with Apple's iOS 27.2 runtime (2026-11-30, sable-compat),
and compared with the Mac's Simulator running the same sable-built `.app`.
Sable draws no status bar; that strip is the one difference every screenshot
has.

### The build corpus (`modules/sable-build/corpus`, corpus.json)

| App | What it uses | Builds | Launch and render | Input through sabled |
|---|---|---|---|---|
| SwiftUITemplate | SwiftUI | yes | matches the Simulator | nothing to tap |
| UIKitTemplate | UIKit, storyboard | yes | matches (an empty view by design) | nothing to tap |
| StoryboardShowcase | UIKit storyboards and xibs, UITabBarController, asset catalog | yes | matches, Liquid Glass tab bar included | a table row pushes its detail; the Controls tab switches |
| PackageShowcase | SwiftUI, SwiftPM resources, swift-algorithms | yes | matches | the button counts taps |
| SwiftDataTemplate | SwiftUI, SwiftData, toolbar | yes | matches | "+" adds an item |
| SimpleLogin | UIKit, networking | yes | matches | the email field takes typing |
| Zeitgeist | SwiftUI (heavy AttributeGraph) | yes | matches, except the app icon's artwork tint | not tried past launch |
| Hackers | SwiftUI, async/await, URLSession over HTTPS | yes | the live front page loads, as on the Simulator | a text story (Ask HN) opens with its comments; a link story crashes in the app's own code: CoreImage's `CIContext().createCGImage` returns nil under Sable (no Metal device) and the app force-unwraps it |
| iOSSampleApp | UIKit, app-delegate life cycle | yes | exits at launch, at the same instruction as on the Simulator: iOS 27 requires UIScene adoption | n/a |

### Open-source apps (clean c8g, 2026-11-30)

Popular MapKit-free apps, at their default branch's head on 2026-11-30. Each
row says whether `sable build` builds it; where it does not, the app was
built with Xcode on a Mac (Simulator SDK, arm64, unsigned) to try the
runtime anyway.

| App | What it uses | `sable build` | Under Sable (through sabled) |
|---|---|---|---|
| Mlem (Lemmy) | SwiftUI, async/await, networking | no: local Swift package references are not resolved ("package product Theming is not provided by any package reference") | The Xcode build loads lemmy.world’s Local feed as a guest, including post text and images, on both Sable and the Simulator. |
| IceCubes (Mastodon), `98098b9c4b59` | SwiftUI, SwiftData, async/await, networking | yes, with its example xcconfig | Add Account loads suggested servers on Sable and the Simulator. On Graviton, entering `mastodon.social` loads its instance details. Dismissing the sheet opens Trending, where tapping a post opens the conversation and its replies. [Instance details](../evidence/app-readiness/icecubes-instance.png) |
| Mastodon, `f3dc8d37ad81` | UIKit, Core Data, motion effects | yes, with two intent-related extensions skipped | The unedited Linux product opens its welcome screen on iOS 27.2. Tapping Learn more opens the education sheet. [Screenshots and rendering limits](../evidence/build/COMPAT.md#mastodon-welcome-screen) |
| NetNewsWire, `43964754dcab` | UIKit, SQLite, WebKit | yes, arm64 Linux builder `46402cd` | A fresh install imported all ten default subscriptions on Linux arm64. All Unread opened with 405 unread articles. The populated timeline also opened on Apple’s iOS 27.2 Simulator. [Fresh-install results](../evidence/build/COMPAT.md#netnewswire-default-feed-import) |
| Swiftfin (Jellyfin) | SwiftUI, Combine, networking | no: local Swift package references | pending |
| Pocket Casts | UIKit and SwiftUI, Core Data, networking | no: local Swift package references | pending |
| Wikipedia | UIKit, Core Data, compositional layouts | no: a binary package needs `unzip`, which the build image lacks | not run |
| Kickstarter | UIKit, ReactiveSwift, networking | no: a binary package needs `unzip` | not run |
| Bitwarden | SwiftUI, Core Data | not tried: its projects are generated by XcodeGen | not run |

What it took, besides `sable build`: aliasing for `mach_vm_remap` without
copy (Zeitgeist aborted in AttributeGraph), networking and the trustd daemon
host (Hackers, [daemons.md](daemons.md)), Swift concurrency's cooperative
thread pool (every hop off the main actor hung), and real-runtime's tab bar
glass and update-scheduler frame source (StoryboardShowcase, SwiftDataTemplate).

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
  the not_supported answer for volume, and turns SandboxDemo to both
  landscapes and back (frames, framed screenshots, a tap in landscape).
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

### System pickers and the share sheet

On iOS 27.2, Sable hosts the color picker and the share sheet inside the
app. The color picker uses Apple's picker UI and delivers selection and
finish events to the app's delegate. The share sheet runs activities from
the app and returns their results through `completionWithItemsHandler`.
Dismissing the sheet without choosing an activity returns a cancelled
result. The available rows depend on the services on the phone. AirDrop
and activities supplied by other installed apps require external services.

| Operation | Status on a real-runtime phone |
| --- | --- |
| Copy in the share sheet | `not_supported` until the phone has its own pasteboard with client identity and consent. UIKit calls the app's completion handler with an error and `completed == false`. |
| Photo library picker | `not_supported`. The photo library must stay in a separate picker process. |
| Document picker | `not_supported`. The file provider must give the app access only to the selected documents. |

An input action that triggers one of these refusals returns
`not_supported`. The app log records the reason. FlowLab exercises these
paths with `-flow color-delegate`, `share`, `share-custom`, `photo` and
`document`.
