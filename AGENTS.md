# AGENTS.md

Sable runs iOS simulator apps on a Linux or macOS host and lets you drive them:
install, launch, screenshot, tap. This file covers driving apps with Sable and,
at the end, working on Sable's code.

## Driving apps

If `sable` is not installed, install it with
`curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh | sh`.
`sable demo` then runs the bundled example app in one command.

Connect over MCP (`sable mcp` on stdio, or `POST http://127.0.0.1:7480/mcp`) or
use the `sable` CLI. Both start the daemon when it isn't running. CLI commands
take `--json` for machine-readable output.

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

Debugging: every error has a stable `code`, a `message` saying what failed and
why, and a `hint` naming the next step. The CLI prints the hint on its own
`hint:` line, and MCP puts it in the tool error's text. CLI exit status: 0 ok,
1 error, 2 usage, 3 not supported.

1. `get_logs` (CLI: `sable logs`) shows the app's stdout and stderr, the
   engine's last word and Sable's `[sabled] launch` / `exited` lines.
2. `list_phones` (CLI: `sable device ls --json`) shows whether the app is
   running, its frame count and exit status, and what the phone can do.
3. `frames_presented` / `settled` on a tap say whether the app redrew. A tap
   that presents no frame means the app is not handling input.

Runtimes: the built-in `sable-profile` runs apps written against Sable's
UIKit subset (the example is FirstFrame: red screen, tap left for blue, tap
right for green). Apple's real runtime is imported by the user (`sable runtime
import ... --accept-apple-license`). On Linux arm64 it launches unmodified apps,
but they render no frames yet. Never import or copy Apple runtimes yourself
unless the user asked you to and accepted Apple's licence.

References: [docs/api.md](docs/api.md) (HTTP routes, MCP tools, errors),
[docs/support-matrix.md](docs/support-matrix.md) (what works where),
[docs/quickstart.md](docs/quickstart.md).

## Working on Sable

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
