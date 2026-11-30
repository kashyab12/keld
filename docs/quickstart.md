# Quick start

Install Sable, run an iOS app, look at its screen and tap it. On a clean Debian
arm64 container this took 128 s end to end. Nearly all of that was the install:
apt and rustup about 89 s, the build 36 s. Every `sable` command after that took
under 130 ms.

## 1. Install (one command)

Linux (x86_64, arm64) or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh | sh
```

The installer builds from source, because there are no release binaries yet. If
Rust is missing it installs a minimal toolchain with rustup. As root on
Debian/Ubuntu it also installs a C linker and `xz`. It puts `sable` and `sabled`
in `/usr/local/bin` (root) or `~/.local/bin`, and tells you if that directory is
not on your PATH. No Apple files are downloaded.

Or with Docker, which needs nothing else on the host:

```sh
docker build -t sable https://github.com/kashyab12/keld.git
docker run -d --name sable -p 127.0.0.1:7480:7480 sable
alias sable='docker exec sable sable'
```

## 2. Run the example app

```sh
sable demo
```

```
dev.sable.FirstFrame is running on phone-1 (547db683, native engine, profile backend): pid 13, 1 frame(s)
```

FirstFrame is Sable's original UIKit scene app. It starts red, turns blue when
you tap the left half and green when you tap the right half. `sable demo`
(and `sable run App.app`) starts the daemon if it isn't running, then creates
and boots a device, installs the app and waits for its first frame.

## 3. Look and touch

```sh
sable screenshot shot.png      # 390x844 points, PNG (name it .jpg for JPEG)
sable tap 300 400              # x, y in points, origin top-left
sable screenshot after.png     # now green
sable logs                     # the app's output, plus Sable's launch and exit lines
```

Open `http://127.0.0.1:7480/` for a live view you can click to tap. In Docker,
add `?token=` and the contents of `docker exec sable cat /data/token`.

When something fails, the error says why and gives a `hint:` with the next
step. Exit status 3 means the runtime can't do that yet, and retrying won't help.

## 4. Hand it to an agent

```sh
claude mcp add sable -- sable mcp     # for any MCP client, the command is `sable mcp`
```

Over HTTP, the same MCP endpoint is `POST http://127.0.0.1:7480/mcp`. See
[AGENTS.md](../AGENTS.md) for the tools and conventions, and [api.md](api.md)
for the HTTP API.

## Your own app

`sable run MyApp.app` takes an arm64 iOS Simulator build: an `.app`, or a
`.zip`/`.ipa` holding one. The built-in runtime runs only apps written against
Sable's UIKit subset, as FirstFrame is. A real app needs Apple's iOS runtime,
which you import from your own Xcode. On Linux arm64 such an app gets through
`UIApplicationMain`, but frames and input are not there yet.
[support-matrix.md](support-matrix.md) has the details.

```sh
# From the installed .simruntime (on a Mac: `xcrun simctl list runtimes -j` prints bundlePath).
# Copying takes about 4 min for iOS 27.2 (16.6 GB); --reference uses it in place.
sable runtime import "/path/to/iOS 27.2.simruntime" --accept-apple-license
# Or from an Xcode .xip that bundles a runtime, on Linux too (needs only xz).
# A 7.6 GB archive took 95 s, and only RuntimeRoot is written.
sable runtime import Xcode.xip --accept-apple-license
sable device create ios --runtime ios-27.2-24b8117
sable run MyApp.app -d ios
```

Nothing from macOS is needed: the three host libraries a simulator process
loads from a Mac's `/usr/lib/system` are Sable's own ([libsystem.md](libsystem.md)).
`--host-libs DIR` makes a runtime use other copies instead, to compare.
