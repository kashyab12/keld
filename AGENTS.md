# AGENTS.md

Sable runs iOS simulator apps on a Linux or macOS host and lets you drive them:
install, launch, screenshot, tap. This file covers driving apps with Sable and,
at the end, working on Sable's code.

## Driving apps

If `sable` is not installed, install it with
`curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh | sh`.
`sable demo` then runs the bundled example app in one command. The app itself
is at `share/sable/examples/FirstFrame.app` under the install prefix
(`/usr/local` or `~/.local`), or `/usr/local/share/sable/examples` in the image.

Connect over MCP (`sable mcp` on stdio, or `POST http://127.0.0.1:7480/mcp`) or
use the `sable` CLI. `sable mcp` and the CLI start the daemon when it isn't
running; an HTTP client needs it running first (`sable daemon status` starts
nothing, any other CLI command such as `sable device ls` does). The address is
`SABLE_ADDR` (default `127.0.0.1:7480`); `sable run` prints it. CLI commands
take `--json` for machine-readable output.

Remote: the Docker image serves `https://HOST:7480` (TLS 1.3, AES-256-GCM or
ChaCha20-Poly1305, hybrid X25519MLKEM768 or SecP384r1MLKEM1024 key exchange
only, ML-DSA-65 certificates with P-384 for clients without ML-DSA) in front of sabled. Agents and MCP clients
use `https://HOST:7480/mcp` with `Authorization: Bearer TOKEN`, trusting the
CA or pinning the key its log prints. The CLI has no TLS: reach a remote
daemon through an SSH tunnel and set `SABLE_ADDR=127.0.0.1:PORT`. A browser
opens `https://HOST:7480/#token=TOKEN` once and then holds a cookie. sabled
refuses plain HTTP off loopback without `--insecure-plain-http`. Details:
`sable docs deploy`.

Loop:

1. `start_phone` (CLI: `sable device create` / `boot`; `sable run APP` does steps 1-3).
   With an imported runtime, `start_phone {device: "iPhone 17 Pro", ios: "27.2"}`
   picks the model and version; `list_devices` lists both (CLI:
   `sable device create NAME --type 'iPhone 17 Pro' --runtime 'iOS 27.2'`).
2. `install_app {path}`: a path *on the Sable host* to an `.app`, or a `.zip`/`.ipa` holding one. Note the returned `bundle_id`.
3. `launch_app {bundle_id}`: returns after the first frame, with a screenshot.
4. Look, act, look: `tap`, `long_press`, `swipe`, `pinch`, `type_text`, `press_key` and `press_button` return a fresh screenshot. Use `screenshot` when you need one without acting. Tap a text field before `type_text`.
5. `get_logs` when the app misbehaves or exits.

Conventions:

- **Points.** Screenshots are 1 pixel per point, origin top-left. Pass the
  pixel coordinates you see straight to `tap`. The profile screen is 390x844;
  a real-runtime phone is 402x874 (iPhone 18 Pro).
- **Framed images.** `frame: true` (CLI `--frame`) draws the phone around a
  screenshot and `touches: true` (`--touches`) marks the last gesture. A
  framed image is bigger than the screen: subtract `screen_in_image` x/y
  (HTTP header `X-Sable-Screen-Rect`) before tapping. Plain screenshots stay
  1:1 with points. The viewer at `/` and `/dashboard` show phones live in
  their frames.
- **One app per phone.** Launching replaces the running app. A launch that is
  refused before it starts (`app_failed` with "Nothing was started") leaves
  the running app alone.
- **Screenshots from actions:** MCP actions attach one. In the CLI every
  action takes `--output shot.png` (with `--frame`, `--touches`), or use
  `sable screenshot` afterwards.
- **`phone`** can be left out when exactly one phone exists or is booted.
- **`not_supported:`** errors mean the phone's runtime cannot do this yet. They
  are not transient, so don't retry; change your plan. `list_phones` shows
  each phone's `capabilities`, with notes on limits.
  - Under the built-in `sable-profile`: `swipe`, `pinch`, `type_text`,
    `press_key`, `press_button`, `rotate` and `open_url`.
  - On the real runtime: volume buttons and `open_url`.
- **Rotation (real runtime):** after `rotate` to a landscape, screenshots are
  wider than tall (the app upright) and tap coordinates are the turned
  screen's points.
- **Real-runtime limits:** swipes scroll without momentum (no fling), and
  `type_text` takes printable ASCII without autocorrect. The software keyboard
  appears when you focus a field and accepts taps. Use `set_keyboard_mode`
  with `mode: "hardware"` to hide it on subsequent app launches. Tab
  bars in SwiftUI apps do not switch tabs yet. An app can stop drawing after
  typing and then swiping: actions then return a `warning`; relaunch it.
- **`app_failed`** says why the app could not start: either Sable's own check
  before launch (for example "not an iOS UI app"), or, when the app started
  and exited, the log lines that name the failure ("What failed:") and the
  last lines. A Swift `Fatal error:`, an uncaught exception or an assertion is
  the app's own bug or missing configuration (often an Info.plist key): fix
  the app (an edited copy of the `.app` is fine; signatures aren't checked)
  and reinstall. A crash inside a system framework means the runtime lacks
  something. Read it before you relaunch, because a relaunch fails the same way.

Debugging: every error has a stable `code`, a `message` saying what failed and
why, and a `hint` naming the next step. That includes usage errors (code `usage`)
and unknown MCP arguments. JSON-RPC protocol errors (bad JSON, unknown method or
tool) use JSON-RPC codes. The CLI prints the hint on its own
`hint:` line, and MCP puts it in the tool error's text. CLI exit status: 0 ok,
1 error, 2 usage, 3 not supported.

1. `get_logs` (CLI: `sable logs`) shows the latest launch: the app's stdout
   and stderr, the engine's errors, and Sable's `[sabled] launch` / `exited`
   lines. `all: true` (CLI `--all`) covers every launch on the phone. An app
   that Sable stopped says `stopped by sabled`.
2. `list_phones` (CLI: `sable device ls --json`) shows whether the app is
   running, its frame count and exit status, and what the phone can do.
3. `frames_presented` / `settled` on an action say whether the app redrew. No
   frame means the touch hit nothing that redraws, or the app is stuck: then
   the result carries a `warning` (the app used the CPU without drawing) and
   `list_phones` shows it on the app. Relaunch the app to recover.

Runtimes: the built-in `sable-profile` runs apps written against Sable's
UIKit subset (the example is FirstFrame: red screen, tap left for blue, tap
right for green). Apple's real runtime is imported by the user (`sable runtime
import ... --accept-apple-license`, with Sable's agent). On Linux arm64 it runs
unmodified UIKit and SwiftUI apps with frames and input. Never import or copy
Apple runtimes yourself unless the user asked you to and accepted Apple's
licence.

Real apps from scratch (import, device types, driving, failures):
`sable docs real-apps`. Docs ship with sable: `sable docs` lists them, and `sable docs NAME` prints
one (for example `sable docs support-matrix`). Hints refer to them that way.

References: [docs/api.md](docs/api.md) (HTTP routes, MCP tools, errors),
[docs/input.md](docs/input.md) (how input reaches real-runtime apps),
[docs/support-matrix.md](docs/support-matrix.md) (what works where),
[docs/quickstart.md](docs/quickstart.md).

## Building apps

To go from source to a running app, build first. `sable build PATH` builds a
SwiftPM package, `.xcodeproj`, `.xcworkspace` or a folder of Swift sources
into a signed iOS Simulator `.app` on Linux, with no Mac
([docs/build.md](docs/build.md)).

1. Once per host, the user imports the SDK from their own Xcode:
   `sable sdk import /path/to/Xcode.app --accept-apple-license`. If a build
   fails with `no_sdk`, ask the user; never import Apple files yourself unless
   they asked and accepted Apple's licence.
2. `build_and_run {path, scheme?}` (MCP) builds, installs, launches and returns
   a screenshot. `build {path}` only builds. CLI: `sable build PATH --run`, or
   `sable build PATH --json` for the `.app` path and warnings.
3. `sable build PATH --list` shows schemes, targets and configurations; pass
   `--scheme` when a workspace has several runnable schemes.
4. A failed build returns the compiler's own diagnostics. Fix the code and
   build again; builds are incremental. `warnings` name what was skipped
   (Metal shaders, app extensions that could not be built, run scripts that need macOS tools).

## Working on Sable

- `sable build` lives in `modules/sable-build` (an extension crate):
  [docs/build.md](docs/build.md) covers its pipeline and the open
  replacements for Xcode's closed tools. Check it end to end with
  `scripts/build-corpus.py` on a Mac with Xcode and Docker.
- Read [docs/cli.md](docs/cli.md) before adding a command, MCP tool, route or
  Apple import. It covers the one `sable` binary, the extension crates and the
  shared `$SABLE_HOME/apple` store.
- Engine: `modules/sable` (loader, interpreter, jit/native backends, Darwin
  personality in `src/darwin`). Product layer: `modules/sabled` (daemon, API,
  MCP, CLI). It drives the engine only through its process interface:
  `sable run` with the frame ring and input FIFO, and `sable sim`.
- The workspace has no external dependencies. Keep it that way. The product layer
  carries its own small HTTP, JSON, plist, zip, PNG, JPEG and WebSocket code.
- Never commit Apple files: SDK-built binaries stay in ignored `artifacts/`,
  and runtimes stay on the user's machine.
- An operation the engine can't do yet goes into `daemon::capabilities` as
  unsupported, with a reason. Never fake one.
- Checks: `cargo fmt --all -- --check`,
  `cargo clippy --all-targets --locked -- -D warnings`,
  `cargo test --release -p sable --test dx` (end to end through the daemon).
