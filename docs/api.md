# sabled API

One daemon per host owns its devices and their running apps. It serves HTTP/JSON,
MJPEG, WebSocket and MCP on one port, which defaults to `127.0.0.1:7480`. Set it
with `SABLE_ADDR` or `sabled --listen`. The `sable` CLI is a client of this API.
Code: `modules/sabled`.

Commands, MCP tools and routes from other crates (such as `sable build`) plug
in through `sabled::ext`. See [cli.md](cli.md).

## Conventions

- **Points.** Coordinates and screenshots use iOS points with the origin at the
  top left. Each device's `screen` gives `width`, `height` and `scale`.
  Screenshots come at 1 pixel per point, so a pixel in the image is the point
  you pass to `tap`.
- **Devices** are addressed by id or name: `/v1/devices/phone-1/...`.
- **Errors** look like `{"error": {"code", "message", "hint", "status"}}`. Codes:
  `invalid_argument` / `bad_request` (400), `unauthorized` (401),
  `forbidden` (403), `not_found` (404), `too_large` (413), `missing_tool` (412),
  `conflict` / `no_app` / `no_frame` / `runtime_not_ready` (409),
  `license_not_accepted` (412), `app_failed` (422, with the engine's last log
  lines), `not_supported` (501), `internal` (500).
- **Apple licence.** `--accept-apple-license` (`accept_apple_license: true`) is
  needed once. It is recorded in `$SABLE_HOME/apple/LICENSE-ACCEPTED` and
  covers every later import, of a runtime or an SDK.
- **`not_supported`** means the operation is defined but this device's runtime
  cannot do it yet. Retrying will not help. See [support-matrix.md](support-matrix.md).
- **Auth.** On loopback no token is needed. On any other address the daemon
  will not start without one: set `SABLE_TOKEN` (16+ characters), or pass
  `--token generate` to write a random one to `$SABLE_HOME/token`. Every
  route except `/v1/health` then needs `Authorization: Bearer TOKEN`, or
  `?token=` for `<img>` and WebSocket clients.
- **Host paths.** Requests that name a file on the daemon's host (`path` in an
  install, a runtime import, `/v1/run`) are accepted only from loopback peers.
  Remote clients upload a `.zip` or `.ipa` body instead.
- **Limits.** JSON bodies are capped at 1 MiB, uploads at 4 GiB (spooled to
  disk), and headers at 64 and 32 KiB. Chunked request bodies are refused: send
  `Content-Length`. The full table is in [security.md](security.md).
- **Hints.** Every error carries a `hint` saying what to do next.

## Routes

| Method and path | Body / query | Result |
|---|---|---|
| `GET /v1/health` | | `{"ok": true}` |
| `GET /v1/info` | | host, engines, backends and their capabilities |
| `GET /v1/runtimes` | | built-in `sable-profile` plus imported runtimes, each with `ready` |
| `POST /v1/runtimes/import` | `{"path", "reference"?, "host_libs"?, "with_apps"?, "accept_apple_license": true}` (`host_libs`: other host libraries than Sable's, for comparisons) | the runtime record |
| `DELETE /v1/runtimes/{id}` | | |
| `GET /v1/devices` | | devices with `state`, `screen`, `capabilities`, `app` |
| `POST /v1/devices` | `{"name"?, "runtime"?, "engine"?}` | the device (201) |
| `GET`, `DELETE /v1/devices/{d}` | | |
| `POST /v1/devices/{d}/boot`, `/shutdown` | | the device |
| `GET /v1/devices/{d}/apps` | | installed apps |
| `POST /v1/devices/{d}/apps` | `{"path": "/on/the/daemon/host/My.app"}`, or a `.zip`/`.ipa` request body | `{"bundle_id", ...}` |
| `DELETE /v1/devices/{d}/apps/{bundle}` | | |
| `POST /v1/devices/{d}/apps/{bundle}/launch` | | `{"pid", "frames", "log"}` after the first frame |
| `POST /v1/devices/{d}/apps/{bundle}/terminate`, `/v1/devices/{d}/terminate` | | `{"exit"}` |
| `POST /v1/devices/{d}/tap` | `{"x", "y", "screenshot"?, "format"?}` | `{"frame", "frames_presented", "settled", "screenshot"?}` |
| `POST /v1/devices/{d}/long_press` | `{"x", "y", "duration_ms"?}` | as tap |
| `POST /v1/devices/{d}/swipe`, `/type`, `/key`, `/button`, `/open_url` | | `not_supported` on every runtime today |
| `GET /v1/devices/{d}/screenshot` | `format=png` (default), `jpeg`, `raw` (BGRA8), `json` (base64); `quality=` | image; headers `X-Sable-Frame`, `X-Sable-Width`, `X-Sable-Height` |
| `GET /v1/devices/{d}/stream` | `quality=`, `fps=` (default 30), `frames=N` | `multipart/x-mixed-replace` MJPEG, one part per new frame |
| `GET /v1/devices/{d}/ws` | WebSocket; `format=png` for PNG frames | binary messages are frames; send `{"type":"tap","x","y"}` text messages, get `{"type":"result"}` or `{"type":"error"}` back |
| `GET /v1/devices/{d}/logs` | `tail=N`, `follow=1` | text |
| `POST /v1/run` | `{"path", "device"?, "engine"?}` | device, app and launch in one call (what `sable run` uses) |
| `POST /mcp` | JSON-RPC 2.0 | MCP (below). Notifications get 202 |
| `POST /v1/shutdown` | | stops every app, then the daemon |
| `GET /` | | live viewer: every running screen, click to tap |

## Input and frames

A `tap` sends touch began and touch ended (`events: 2`). Under the profile runtime the app
presents one frame per event it handles, so a tap waits until both frames have
arrived (`settled: true`), or 10 s. `frames_presented` counts them. A screenshot
taken after the call shows the app's reaction. Pass `"screenshot": true` to get
that screenshot in the same reply.

## MCP

`sable mcp` speaks MCP on stdio and forwards to `POST /mcp`. Remote clients can
use the HTTP endpoint directly. Tools:

`list_devices` (runtimes you can start), `list_phones`, `start_phone`,
`stop_phone`, `delete_phone`, `install_app`, `list_apps`, `launch_app`,
`terminate_app`, `uninstall_app`, `screenshot`, `tap`, `long_press`, `swipe`,
`type_text`, `press_key`, `press_button`, `open_url`, `get_logs`.

Tool results put their JSON in the text item and also in
`structuredContent`. Screenshot metadata gives `width` and `height` in points,
`scale: 1` (the image's pixels per point, always 1) and `pixel_scale` (the
device's own pixels per point, before Sable scaled the image to points).

`phone` is optional when exactly one phone exists or is booted. `tap`,
`long_press` and `launch_app` return a fresh screenshot as an image content item
unless `screenshot: false`. An unsupported action returns `isError: true` with
text beginning `not_supported:`.

## How it drives the engine

Each launch is one engine process:

```
sable run APP/EXE native|jit|interp BUDGET --main \
  --lib UIKit.dylib --lib Foundation.dylib --lib libobjc.dylib --lib libSystem.dylib \
  --info-plist Info.bplist --input input.fifo --frames DIR \
  --frame-ring /dev/shm/sable-....ring --frame-notify notify.fifo --frame-slots 4
```

The daemon writes JSON-lines touch events to the input FIFO. It reads `n slot`
lines from the notify FIFO and copies frame `n` out of the ring, checking the
slot header before and after the copy ([firstframe.md](firstframe.md)). For an
imported runtime it runs `sable sim --root ROOT EXE` with `SABLE_SIM_CACHE`,
`SABLE_SIM_HOME` and, for a runtime imported with `host_libs`, `SABLE_SIM_HOST_LIBS` (the device's `data/`). Both paths keep
the engine's one-guest-per-process seccomp sandbox.
