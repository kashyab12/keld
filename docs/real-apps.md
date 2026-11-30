# Running real iOS apps

Sable runs unmodified UIKit and SwiftUI simulator builds on Linux arm64 with
Apple's iOS Simulator runtime, which you import from your own Xcode. Sable
never ships Apple files. This page goes from an empty machine to a running,
driven app. On a typical server that takes about five minutes.

## 1. What you need

Copy these from a Mac with Xcode to the Linux arm64 machine:

| What | Where it is on the Mac | Needed |
|---|---|---|
| The iOS runtime | `iOS 27.2.simruntime`: `xcrun simctl runtime list -v` prints its path (or use Xcode's `.xip`) | yes |
| Device types | `/Library/Developer/CoreSimulator/Profiles/DeviceTypes` (the whole folder) | yes |
| Sable's agent | built on the Mac with `scripts/build-sim-agent.sh` from the Sable repository | for frames and input |
| Your app | an arm64 iOS Simulator build: `MyApp.app`, or a `.zip`/`.ipa` holding one | yes |

You don't need the macOS host libraries: Sable has its own.

## 2. Install and import

```sh
curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh | sh

sable runtime import /data/RuntimeRoot --reference \
  --agent /data/libSableAgent.dylib --device-type /data/DeviceTypes --accept-apple-license
```

- `PATH` can be the `.simruntime`, its `Contents/Resources/RuntimeRoot`, or an
  Xcode `.xip`.
- `--reference` uses the runtime where it is, which is instant. Without it, Sable
  copies the runtime (about 16 GB) into `$SABLE_HOME`.
- `--device-type` takes one `NAME.simdevicetype` or the whole folder. On a
  Mac, every iPhone and iPad type comes along by itself. Add more later with
  `sable devicetype import DIR`.
- `--accept-apple-license` confirms you may use Apple's files on this machine.
  Sable records it once.

Check the import with `sable runtime ls` (shows `ready`) and `sable devicetype ls`.

## 3. Make a phone and run your app

```sh
sable device create phone --type 'iPhone 17 Pro' --runtime 'iOS 27.2'
sable run MyApp.app -d phone --output first.png
```

The first launch on a machine takes 6–25 s while the runtime's caches warm.
Later launches take about a second. `sable device ls` shows each phone's
device type, runtime and app.

## 4. Drive it

Coordinates are iOS points. In a plain screenshot, one pixel is one point, so
the pixel you see is the point you tap.

```sh
sable screenshot s.png                 # look
sable tap 200 128                      # touch at (x, y)
sable type 'hello'                     # into the focused field (tap it first)
sable key return                       # keys: `sable help key`
sable swipe 200 600 200 250            # drag up: scrolls the content up
sable long-press 200 300; sable pinch 200 400 2; sable button home
sable tap 250 449 --output after.png --frame --touches   # act, then save a framed shot
```

Every action prints how many frames the app presented in reply. With 0 frames,
either the touch hit nothing that redraws, or the app is stuck: Sable then
prints a `warning:` and `sable device ls` marks the phone `STUCK`.

Framed screenshots (`--frame`) are larger than the screen. The output says
where the screen sits in the image: subtract that offset before you tap.

From source: `sable build PATH --run` builds a SwiftPM package or Xcode
project on this host and runs it (`sable docs build`). In the viewer, **Run
project** does the same with a live build log. A failed build lists each
compiler error by file and line, with a hint naming the first one to fix.

Watch live in a browser at `http://127.0.0.1:7480/` (one phone in its device
frame, with clicks and drags) or `/dashboard` (every phone).

## 5. When an app fails

`sable run` reports `app_failed` with the lines that name the failure (a Swift
`Fatal error:`, an uncaught exception, a signal) and the last log lines.
`sable logs` has the whole log of the latest launch, including the app's
`print()` output.

- **The app's own error** (fatal error, exception, assertion): fix the app.
  Often an Info.plist key, a resource or a setting is missing. Then reinstall
  and relaunch. You can edit a copy of the `.app` directly: Sable doesn't check
  code signatures.
- **A signal inside a system framework, or `unimplemented` engine lines just
  before the exit**: the runtime lacks something the app uses. See
  `sable docs support-matrix`.

`sable logs` hides the engine's repeated `unimplemented ...` lines, which
are usually harmless, and counts them. `--verbose` shows them.

## Limits today

- Swipes scroll without momentum (no fling).
- Tap a field to show the software keyboard, then tap its keys or use `type`
  for printable ASCII. To hide the keyboard on the phone's next app launch,
  use `sable device keyboard NAME hardware`. Use `software` to restore it.
- SwiftUI tab bars don't switch tabs yet. Translucent "glass" bars draw
  incompletely. The status bar is UIKit's own, drawn as the Simulator shows
  it (`SABLE_STATUS_TIME=9:41` pins the clock).
- An app can stop drawing after typing followed by a swipe. Sable warns when
  this happens; relaunch the app (`sable app launch BUNDLE_ID`) to recover.
- `rotate` turns the app: in landscape, screenshots are wider than tall and
  taps use the turned screen's points.
- Volume buttons and opening URLs return `not_supported`.
- Apps reach the internet over HTTP and HTTPS (certificates checked by the
  runtime's own trustd). sabled's default `SABLE_PHONE_NETWORK=on` refuses
  private, link-local and metadata addresses (EHOSTUNREACH, logged): a
  server on your LAN or on this host needs `SABLE_PHONE_NETWORK=open`. See
  `sable docs daemons`.

The full table is in `sable docs support-matrix`, and the HTTP and MCP
interface in `sable docs api`.
