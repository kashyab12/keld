# AGENTS.md

Sable runs iOS simulator apps on a Linux or macOS host and lets you drive them:
install, launch, screenshot, tap. This file covers driving apps with Sable and,
at the end, working on Sable's code.

## Driving apps

Connect over MCP (`sable mcp` on stdio, or `POST http://127.0.0.1:7480/mcp`) or
use the `sable` CLI. Both start the daemon when it isn't running.

Loop:

1. `start_phone` (CLI: `sable device create` / `boot`; `sable run APP` does steps 1-3).
2. `install_app {path}`: a path *on the Sable host* to an `.app`, or a `.zip`/`.ipa` holding one. Note the returned `bundle_id`.
3. `launch_app {bundle_id}`: returns after the first frame, with a screenshot.
4. Look, act, look: `tap {x, y}` and `long_press` return a fresh screenshot. Use `screenshot` when you need one without acting.
5. `get_logs` when the app misbehaves or exits.

Conventions:

- **Points.** Screenshots are 1 pixel per point, origin top-left. Pass the
  pixel coordinates you see straight to `tap`. The profile screen is 390x844.
- **One app per phone.** Launching replaces the running app.
- **`phone`** can be left out when exactly one phone exists or is booted.
- **`not_supported:`** errors mean the phone's runtime cannot do this yet. They
  are not transient, so don't retry. Change your plan: under the built-in
  `sable-profile` runtime, `swipe`, `type_text`, `press_key`, `press_button` and
  `open_url` all return it. `list_phones` shows each phone's `capabilities`.
- **`app_failed`** carries the engine's last log lines. Usually the app uses
  something the runtime lacks. Read them before you relaunch.

Runtimes: the built-in `sable-profile` runs apps written against Sable's
UIKit subset (the example is FirstFrame: red screen, tap left for blue, tap
right for green). Apple's real runtime is imported by the user (`sable runtime
import ... --accept-apple-license`). On Linux arm64 it launches unmodified apps,
but they render no frames yet. Never import or copy Apple runtimes yourself
unless the user asked you to and accepted Apple's licence.

References: [docs/api.md](docs/api.md) (HTTP routes, MCP tools, errors),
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
