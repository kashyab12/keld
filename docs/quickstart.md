# Quick start

Run an iOS app under Sable, look at its screen and tap it. About five minutes,
most of it the first build.

## 1. Get Sable

With Docker (Linux arm64 or x86_64 host, or a Mac):

```sh
docker build -t sable .
docker run -d --name sable -p 127.0.0.1:7480:7480 -e SABLE_TOKEN=dev sable
alias sable='docker exec sable sable'
```

From source (Rust 1.93.1 or newer; Linux or macOS):

```sh
cargo build --release
export PATH="$PWD/target/release:$PATH"
```

## 2. Run the example app

FirstFrame is Sable's original UIKit scene app. A red screen turns blue when you
tap its left half and green when you tap its right half.

```sh
# Docker: the image ships it
sable run /usr/local/share/sable/examples/FirstFrame.app
# From source: package the committed SDK-free build
scripts/make-firstframe-app.sh /tmp && sable run /tmp/FirstFrame.app
```

```
dev.sable.FirstFrame is running on phone-1 (024b21fa, native engine, profile backend): pid 13, 1 frame(s)
```

`sable run` starts the daemon if it isn't running, creates a device, boots it,
installs the app and waits for its first frame.

## 3. Look and touch

```sh
sable screenshot shot.png      # 390x844 points, PNG (use .jpg for JPEG)
sable tap 300 400              # x, y in points, origin top-left
sable screenshot after.png     # now green
sable logs                     # the app's output plus Sable's launch/exit lines
```

Open `http://127.0.0.1:7480/` (append `?token=dev` for the Docker setup) for a
live view you can click to tap.

## 4. Hand it to an agent

```sh
claude mcp add sable -- sable mcp     # any MCP client: the command is `sable mcp`
```

Over HTTP, the same MCP endpoint is `POST http://127.0.0.1:7480/mcp`. See
[AGENTS.md](../AGENTS.md) for the tools and their conventions, and
[api.md](api.md) for the HTTP API.

## Your own app

`sable run MyApp.app` (or a `.zip`/`.ipa` holding one) takes an arm64
iOS Simulator build. Today the built-in runtime runs only apps written against
Sable's small UIKit subset, which is what FirstFrame uses. A real app needs
Apple's iOS runtime, which you import from your own Xcode install. On Linux
arm64 such an app gets through `UIApplicationMain`, but frames and input are not
there yet. [support-matrix.md](support-matrix.md) has the details.

```sh
sable runtime import "/path/to/iOS 27.2.simruntime" --accept-apple-license
sable device create ios --runtime ios-27.2-24b8117
sable run MyApp.app -d ios
```
