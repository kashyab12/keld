# CLI and crate layout

Read this before adding a `sable` subcommand, an MCP tool or an HTTP route. It
fixes the layout so build, run and drive stay one tool.

## One binary

`sable` (`modules/sable/src/main.rs`) is the only CLI. `sabled` is the same
program started as a daemon (`modules/sable/src/bin/sabled.rs`, equivalent to
`sable daemon`). Dispatch order:

1. **Extension commands**: whoever registered `args[1]` (below).
2. **Product commands** in `modules/sabled/src/cli.rs`: `run APP`, `device`,
   `app`, `tap`, `screenshot`, `stream`, `logs`, `runtime`, `daemon`, `mcp`,
   `info`, `help`.
3. **Engine commands**, unchanged: `inspect`, `run FILE ENGINE`, `bench`, `sim`.

`sable run X` is a product command when X is a directory or ends in `.app`,
`.zip` or `.ipa`. Otherwise it is the engine's `run`.

## Crates

| Crate | Owns | Depends on |
|---|---|---|
| `modules/sable` | the engine, and both binaries | `sabled`, and each extension crate |
| `modules/sabled` | daemon, HTTP API, MCP server, device/app/runtime CLI, the Apple asset store (`apple.rs`), the extension trait (`ext.rs`) | nothing external |
| `modules/sable-build` (planned; the build Fin's) | `sable sdk`, `sable build`, MCP `build` / `build_and_run`, `/v1/sdks`, `/v1/build` | `sabled` |

To add an extension crate:

1. Create the crate under `modules/` and add it to the workspace `members`.
2. Implement `sabled::ext::Extension` on a static (`pub static EXTENSION: Build = Build;`).
3. Add it as a dependency of `modules/sable/Cargo.toml` and list it in
   `modules/sable/src/extensions.rs`: `vec![&sable_build::EXTENSION]`. Both
   binaries include that file, so the daemon serves the extension's MCP tools
   and routes whichever binary started it.

`Extension` has `commands()`, `usage()` (appended to `sable help`), `run(args)`
(returns an exit status), and optional `mcp_tools()`, `mcp_call()` and
`route()`. The unit test in `ext.rs` is a minimal working example.

Keep the workspace free of external crates, as the engine and `sabled` are. If a
build step truly needs a tool (clang, swiftc, ld64, codesign), run it from the
imported SDK or the host as a process. Do not add it as a crate.

## Conventions every command follows

- Flags: `-d/--device NAME_OR_ID` (or `SABLE_DEVICE`), `--json` (one JSON
  document on stdout), `SABLE_HOME`, `SABLE_ADDR`, `SABLE_TOKEN`.
- Exit status: 0 ok, 1 error, 2 usage, 3 not supported.
- Errors are `sabled::error::ApiError`: a stable `code`, a message saying what
  failed and why, and `.hint("...")` with the next step. Codes without a
  specific hint get the default in `error::default_hint`. The CLI prints
  `hint:` lines, and MCP and HTTP include the hint. Use `not_supported` (501)
  for anything defined but not working yet. Never fake it.
- Requests that name a host path (build a project at PATH, import an SDK)
  should call the daemon's loopback-only rule (`sabled::daemon::local_paths(req)`)
  when they come over HTTP. Remote clients upload an archive instead.
- Talk to the daemon with `sabled::cli::Client::connect(&paths, true)`, which
  starts it when needed. Pure local work that may be long (imports, builds) can
  run in the CLI process without the daemon.
- `--run` (`sable build --run`) calls `sabled::cli::run_app(app, device,
  engine, json)`. It does exactly what `sable run APP` does and prints the same
  output.
- An MCP tool that builds and launches (`build_and_run`) calls
  `Daemon::run(app, phone, engine)` inside `mcp_call`, then returns
  `sabled::mcp::with_shot(d, device_id, args, result)` so that, like every
  action, it ends with a fresh screenshot. Reuse the argument names `phone`,
  `screenshot` and `format`.

## The Apple asset store

Every import of Apple files goes through `sabled::apple` and lands in one place:

```
$SABLE_HOME/apple/
  LICENSE-ACCEPTED     written once by --accept-apple-license; covers every import
  runtimes/<id>/       runtime.json, root/ (or a reference), cache/, hostlib/ (only with --host-libs)   (sable runtime import)
  devicetypes/NAME.simdevicetype/Contents/Resources/{capabilities,profile}.plist
                       device types: property lists only                       (sable devicetype import)
  sdks/<id>/           sdk.json and the SDK/toolchain files                     (sable sdk import)
  tmp/                 apple::Scratch dirs: .xip expansion, removed after use
```

- Gate every import with `apple::require_license(&paths, accept_flag)`.
- For an `Xcode.app` directory, read from it in place (`apple::xcode_app`).
  For a `.xip`, call `apple::extract_xip(paths, xip, &select)` with a selector
  that maps archive paths (`Xcode.app/Contents/Developer/...`) to output paths
  and returns `None` for everything else. Only the selected files are written,
  so an SDK import writes gigabytes rather than the ~40 GB of a whole Xcode. It
  needs only `xz` on any OS (Sable reads xar, pbzx and cpio itself) and prints
  progress. `runtime::runtime_member` is the runtime's selector, as an example.
- Each asset keeps a `<kind>.json` record with at least `id`, `kind`, `version`,
  `build`, `source`, `mode` (`copy` | `reference`) and `imported_at`.
  `apple::records(dir, "sdk.json")` lists them.
- Ids are lowercase: `ios-27.2-24b8117` for a runtime, and for an SDK something
  like `iphonesimulator-27.2-24b5084`.
- Nothing under `apple/` is ever committed, baked into an image or uploaded.

## Command map

| Command | Owner |
|---|---|
| `sable demo`, `sable run APP`, `device`, `app`, `tap`, `long-press`, `swipe`, `pinch`, `type`, `key`, `button`, `rotate`, `screenshot`, `stream`, `logs` | sabled |
| `sable runtime import\|ls\|rm` | sabled |
| `sable devicetype ls\|import DIR`, `sable frame [--type NAME] [--output F.svg\|F.png]` | sabled |
| `sable daemon`, `mcp`, `info` | sabled |
| `sable sdk import\|ls\|rm` | sable-build |
| `sable build [PATH] [--scheme S] [--configuration C] [--run] [-d DEVICE]` | sable-build |
| `sable inspect`, `run FILE ENGINE`, `bench`, `sim` | engine |

Device-frame art lives in `sabled::frame` with no daemon dependencies, so other
crates and tools (a grid video, a report) can reuse it: build a
`DeviceSpec` (`devicetype::find(paths, name).spec`, `DeviceSpec::from_capabilities`
or `DeviceSpec::generic`), then `frame::layout` for geometry, `frame::svg` for
vector art, or `frame::compose(spec, bgra, w, h, touches, scale)` to put a
screen and touch circles inside the frame as BGRA pixels.
`modules/sabled/examples/frames.rs` renders it for a set of device types.

MCP tools: [api.md](api.md) lists the core set. sable-build adds `build` and
`build_and_run`.
