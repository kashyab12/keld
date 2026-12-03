# sabled API

One daemon per host owns its devices and their running apps. It serves HTTP/JSON,
MJPEG, WebSocket and MCP on one port, which defaults to `127.0.0.1:7480`. Set it
with `SABLE_ADDR` or `sabled --listen`. The `sable` CLI is a client of this API.
sabled speaks plain HTTP and refuses a non-loopback address unless given
`--insecure-plain-http`. Remote clients reach it through a TLS front: the
Docker image serves `https://HOST:7480` (TLS 1.3, AES-256-GCM or ChaCha20-Poly1305,
X25519MLKEM768 or SecP384r1MLKEM1024 key exchange, ML-DSA-65 or P-384
certificates) in front of sabled on `127.0.0.1:7481`. See [deploy.md](deploy.md#remote-access).
Code: `modules/sabled`.

Commands, MCP tools and routes from other crates (such as `sable build`) plug
in through `sabled::ext`. See [cli.md](cli.md).

## Conventions

- **Points.** Coordinates and screenshots use iOS points with the origin at the
  top left. Each device's `screen` gives `width`, `height` and `scale`.
  Screenshots come at 1 pixel per point, so a pixel in the image is the point
  you pass to `tap`. A framed image (`frame=1`) is larger: the
  `X-Sable-Screen-Rect` header (MCP: `screen_in_image`) says where the screen
  sits in it, so subtract that origin before tapping.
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
- **Auth.** On loopback no token is needed unless one is set. On any other
  address the daemon will not start without one: set `SABLE_TOKEN` (16+
  characters), or pass `--token generate` to write a random one to
  `$SABLE_HOME/token` (the image does). With a token, every route except
  `GET /v1/health`, `GET /` and `GET /dashboard` (static pages) needs
  `Authorization: Bearer TOKEN`, compared in constant time. The token is never
  accepted in the URL: `?token=` gets 401, because URLs end up in logs and
  history. Browsers sign in with a cookie instead (`/v1/session`, below). A
  daemon without a token refuses (403) any request that came through a proxy
  (it carries `X-Forwarded-For`, `Forwarded` or `X-Forwarded-Proto`).
- **Browser sign-in.** Open `https://HOST:7480/#token=TOKEN`: the fragment
  never reaches a server. The viewer posts it once to `POST /v1/session`,
  which sets the `sable_token` cookie (`HttpOnly; Secure; SameSite=Strict;
  Path=/`), and removes it from the address bar. The page's requests,
  `<img>` streams and WebSockets carry the cookie. A cookie counts only when
  the request has no `Origin` header or its `Origin` names the request's
  `Host`. Without a cookie the pages ask for the token.
- **Host paths.** Requests that name a file on the daemon's host (`path` in an
  install, a runtime import, `/v1/run`) are accepted only from loopback peers
  that did not come through a proxy. Remote clients upload a `.zip` or `.ipa`
  body instead. (MCP's `install_app` takes a host path from any authorized
  client.)
- **Limits.** JSON bodies are capped at 1 MiB, uploads at 4 GiB (spooled to
  disk), and headers at 64 and 32 KiB. Chunked request bodies are refused: send
  `Content-Length`. The full table is in [security.md](security.md).
- **Hints.** Every error carries a `hint` saying what to do next.

## Routes

| Method and path | Body / query | Result |
|---|---|---|
| `GET /v1/health` | | `{"ok": true}` |
| `GET /`, `GET /dashboard` | `?device=` (viewer) | the viewer and the dashboard (static pages, no token needed) |
| `POST /v1/session` | `Authorization: Bearer TOKEN` | `{"signed_in": true}` and the `sable_token` cookie |
| `GET /v1/session` | | 200 when the request is authorized (the pages' sign-in check) |
| `DELETE /v1/session` | | clears the cookie |
| `GET /v1/info` | | host, engines, backends and their capabilities |
| `GET /v1/runtimes` | | built-in `sable-profile` plus imported runtimes, each with `ready` |
| `POST /v1/runtimes/import` | `{"path", "reference"?, "host_libs"?, "dyld_cache"?, "agent"?, "device_type"?, "with_apps"?, "accept_apple_license": true}`; for an imported runtime, `agent`/`device_type` alone update it; `host_libs` is only for comparisons: other host libraries than Sable's own | the runtime record |
| `DELETE /v1/runtimes/{id}` | | |
| `GET /v1/devices` | | devices with `state`, `screen`, `capabilities`, `app` |
| `GET /v1/devicetypes` | | every imported device type: `name`, `idiom`, `width`, `height` (points), `scale`, `corner_radius`, `home_button`, `cutout` (`dynamic_island`, `notch`, `none`), `min_runtime`, `max_runtime` |
| `POST /v1/devicetypes/import` | `{"path"}`: a `NAME.simdevicetype` or a directory of them (loopback only) | `{"imported": [names]}` |
| `GET /v1/devicetypes/{name}/frame.svg` | | the type's device-frame drawing (SVG, points) |
| `POST /v1/devices` | `{"name"?, "runtime"?, "type"?, "engine"?, "scale"?}`: `runtime` is an id, `iOS 27.2` or `27.2`; `type` a device type name (case-insensitive), checked against the iOS versions it runs (scale 1 renders a real-runtime phone at 1x: much cheaper) | the device (201) |
| `GET`, `DELETE /v1/devices/{d}` | | |
| `POST /v1/devices/{d}/boot`, `/shutdown` | | the device |
| `POST /v1/devices/{d}/keyboard` | `{"mode":"software"}` (default) or `{"mode":"hardware"}` | the device with its saved `keyboard_mode`, effective on the next app launch |
| `GET /v1/devices/{d}/apps` | | installed apps |
| `POST /v1/devices/{d}/apps` | `{"path": "/on/the/daemon/host/My.app"}`, or a `.zip`/`.ipa` request body | `{"bundle_id", ...}` |
| `DELETE /v1/devices/{d}/apps/{bundle}` | | |
| `POST /v1/devices/{d}/apps/{bundle}/launch` | | `{"pid", "frames", "log"}` after the first frame |
| `POST /v1/devices/{d}/apps/{bundle}/terminate`, `/v1/devices/{d}/terminate` | | `{"exit"}` |
| `POST /v1/devices/{d}/tap` | `{"x", "y", "settle"?, "screenshot"?, "format"?}` | `{"frame", "frames_presented", "settled", "latency_ms", "screenshot"?}`; `settle: false` returns at the first frame after touch-down; `latency_ms` is touch-down to that frame |
| `POST /v1/devices/{d}/long_press` | `{"x", "y", "duration_ms"?}` | as tap |
| `POST /v1/devices/{d}/swipe` | `{"start_x", "start_y", "end_x", "end_y", "duration_ms"?}` (300) | as tap; eases out and rests before lifting (no momentum) |
| `POST /v1/devices/{d}/pinch` | `{"x", "y", "scale", "duration_ms"?}` (500): two fingers from 100 points apart to 100*scale | as tap |
| `POST /v1/devices/{d}/type` | `{"text"}`: printable ASCII, tab, newline (US layout) | as tap, plus `characters` |
| `POST /v1/devices/{d}/key` | `{"key"}`: return, delete, escape, tab, space, up, down, left, right, forward_delete, or one character | as tap |
| `POST /v1/devices/{d}/button` | `{"button"}`: home, lock (volume: `not_supported`) | as tap |
| `POST /v1/devices/{d}/status_bar` | `{"time"?, "battery"?, "charging"?, "wifi"?, "cellular"?, "clear"?}` | real runtime: the status bar the phone shows, like `simctl status_bar override`, from the app's next launch. `time` is "H:MM" (default "9:41") or "live" (the clock); `battery` 0-100 (default 100), `wifi` bars 0-3 (default 3), `charging` and `cellular` (the "no service" dots or "Carrier", default true) booleans; `clear` drops the settings. Stored with the phone (`status_bar` in its record) |
| `POST /v1/devices/{d}/rotate` | `{"orientation"}` | real runtime: `portrait`, `landscape_left` (the device turned left), `landscape_right`, `portrait_upside_down`; landscape frames are wider than tall and points follow them. `not_supported` under sable-profile |
| `POST /v1/devices/{d}/open_url` | | `not_supported` on every runtime today |
| `GET /v1/devices/{d}/screenshot` | `format=png` (default), `jpeg`, `raw` (BGRA8), `json` (base64); `quality=`; the look options below | image; headers `X-Sable-Frame`, `X-Sable-Width`, `X-Sable-Height`, `X-Sable-Screen-Rect` (`x y w h` of the screen in the image, in points) |
| `GET /v1/devices/{d}/stream` | `quality=`, `fps=` (default 30), `frames=N`; the look options | `multipart/x-mixed-replace` MJPEG, one part per new frame (and per touch while touches are drawn) |
| `GET /v1/devices/{d}/ws` | WebSocket; `format=png` for PNG frames; `tiles=1` for changed rectangles only (below); `fps=`; the look options | binary messages are frames; send `{"type":"tap","x","y"}` text messages, get `{"type":"result"}` or `{"type":"error"}` back |
| `GET /v1/devices/{d}/frame` | | the frame layout: `width`, `height` and `screen` `{x, y, width, height, radius}` in points, and `device` |
| `GET /v1/devices/{d}/frame.svg` | | the phone's device-frame drawing |
| `POST /v1/devices/{d}/touch` | `{"phase": "began"/"moved"/"ended", "x", "y"}` or `{"phase", "touches": [[x, y], ...]}` (up to 5 fingers; also `cancelled`) | `{"sent"}`; one raw touch event, what the viewer sends while you drag. Moves need `swipe`, several fingers `pinch` |
| `GET /v1/devices/{d}/logs` | `tail=N`, `follow=1` | text |
| `POST /v1/run` | `{"path", "device"?, "type"?, "runtime"?, "engine"?}`: with `type`/`runtime`, reuses a matching phone (booted first) or makes one | device, app and launch in one call (what `sable run` uses) |
| `POST /mcp` | JSON-RPC 2.0 | MCP (below). Notifications get 202 |
| `POST /v1/shutdown` | | stops every app, then the daemon |
| `GET /` | `device=` to show one | live viewer: every running phone in its device frame; click to tap, drag to swipe, Home/Lock, framed screenshot download |
| `GET /dashboard` | | every phone on the host, live, in a grid |
| `POST /v1/builds` | `{"path", "scheme"?, "configuration"?, "target"?, "phone"?, "run"?: true}` (loopback only: a project on this host) | the build job (`id`, `state`: building, launching, done or failed). Runs `sable build` (docs/build.md), then installs and launches the app like `/v1/run` |
| `GET /v1/builds`, `/v1/builds/{id}` | | jobs; a finished one has `product` and `run`, or `error` and `diagnostics`: the compiler's errors and warnings as `{severity, file, line, column, message}`, with a hint naming the first error to fix |
| `GET /v1/builds/{id}/log` | `follow=1` streams until the job ends | the build's progress lines and the compiler's output, as text |

## Device frames and touches

Screenshots, the MJPEG stream and the WebSocket take the same look options
(query string; MCP `screenshot` takes `frame`, `touches` and `scale`):

- `frame=1` draws the phone around its screen: body, side buttons, Dynamic
  Island, notch or home button, sized from the device type's screen and corner
  radius. The drawing is Sable's own vector art (`sabled::frame`), not Apple
  artwork. Sable profile phones get a plain modern phone.
- `touches=1` draws touch circles like the Simulator's Show Touches: on a
  screenshot, the last gesture (its end points, and the path of a drag); on
  live video, fingers as they move, fading for 0.3 s after they lift.
- `scale=K` (0.25 to 3) is the image's pixels per point; `bg=RRGGBB` the colour
  behind a framed JPEG (PNG keeps it transparent).

Without options images are exactly the screen, as before.

## Input and frames

A `tap` sends touch began and touch ended (`events: 2`). On the real
runtime the finger stays down 60 ms. The agent confirms UIKit handled the
last event and had a chance to render. The daemon then waits for 0.4 s
of quiet (up to 5 s of changing frames). A handled tap can return zero new
frames. If delivery is unconfirmed after 10 s, the action returns
`settled: false` and a warning. The input may still take effect. A rotate
requires a frame in the requested orientation and returns
`orientation_timeout` (504) when the deadline expires. Under the profile runtime the app
presents one frame per event it handles, so a tap waits until both frames have
arrived (`settled: true`), or 10 s. `frames_presented` counts them. A screenshot
taken after the call shows the app's reaction. Pass `"screenshot": true` to get
that screenshot in the same reply.

## Live streams: whole frames or tiles

The MJPEG stream and the WebSocket send an image only when something visible
changed. An idle phone costs nothing but a wake-up every half second. Each stream
renders incrementally: the device art is drawn once, and only the part of the
screen that changed is redrawn.

With `tiles=1` (JPEG only) each binary WebSocket message carries just the
changed rectangles of the image. The format, little endian:

```
"SBT1"  u16 image width  u16 image height  u32 frame number  u16 count
count x (u16 x, u16 y, u16 w, u16 h, u32 bytes)   then the JPEGs in order
```

The first message covers the whole image. Rectangles sit on a 16-pixel grid
(the JPEG block size, so patches leave no seams). When more than half the
image changes, one whole-image rectangle is sent instead. Draw each JPEG at
(x, y) on a canvas of the image size, in order. The viewer and dashboard do
exactly this (`tileStream` in their source). Costs with 50 phones are in
[evidence/lab/2026-11-30-streams.md](../evidence/lab/2026-11-30-streams.md).

## MCP

`sable mcp` speaks MCP on stdio and forwards to `POST /mcp`. Remote clients
(agents, MCP clients) use the HTTP endpoint through the TLS front:
`https://HOST:7480/mcp` with `Authorization: Bearer TOKEN`, trusting the
front's CA or pinning its key ([deploy.md](deploy.md#remote-access)). Tools:

`list_devices` (runtimes and device types you can start), `list_phones`, `start_phone`,
`set_keyboard_mode` (`phone`, `mode`), `stop_phone`, `delete_phone`, `install_app`, `list_apps`, `launch_app`,
`terminate_app`, `uninstall_app`, `screenshot`, `tap`, `long_press`, `swipe`,
`pinch`, `type_text`, `press_key`, `press_button`, `rotate`, `open_url`, `get_logs`.

Tool results put their JSON in the text item and also in
`structuredContent`. Screenshot metadata gives `width` and `height` in points,
`scale: 1` (the image's pixels per point, always 1) and `pixel_scale` (the
device's own pixels per point, before Sable scaled the image to points).

`start_phone {device: "iPhone 17 Pro", ios: "27.2"}` reuses a matching phone or
makes one. `phone` is optional when exactly one phone exists or is booted. `tap`,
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
`SABLE_SIM_HOME` (the device's `data/`) and, only for a runtime imported with
`host_libs`, `SABLE_SIM_HOST_LIBS`. Both paths keep the engine's
one-guest-per-process seccomp sandbox.
