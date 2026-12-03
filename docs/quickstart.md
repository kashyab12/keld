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

The installer prints the SHA-256 of the source it downloaded. To check it before
anything is extracted, pin a commit and the hash of its tarball from a copy you
trust; a mismatch stops the install:

```sh
curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh \
  | SABLE_REF=COMMIT SABLE_SHA256=HASH sh
```

There are no signed releases yet, so without `SABLE_SHA256` the source is trusted
as GitHub's HTTPS delivered it. `sh install.sh --help` lists every setting.

Or with Docker, which needs nothing else on the host:

```sh
docker build -t sable https://github.com/kashyab12/keld.git
docker run -d --name sable -p 127.0.0.1:7480:7480 -v sable-data:/data sable
docker logs sable  # certificate fingerprints; see docs/deploy.md for trust setup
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

Open `http://127.0.0.1:7480/` for a live view: each phone inside its device
frame, with touch circles. Click to tap, drag to swipe. `/dashboard` shows every
phone on the host in a grid. In Docker the address is HTTPS: trust the
certificate as described in [deploy.md](deploy.md#remote-access), then open
`https://127.0.0.1:7480/#token=TOKEN`, replacing `TOKEN` with the contents
of `docker exec sable cat /data/token`. The page trades the fragment for a
secure cookie and removes it from the address bar.

`sable screenshot shot.png --frame --touches` saves the same look: the phone
around the screen and the last gesture's touch circles.

When something fails, the error says why and gives a `hint:` with the next
step. Exit status 3 means the runtime can't do that yet, and retrying won't help.

## 4. Hand it to an agent

```sh
claude mcp add sable -- sable mcp     # for any MCP client, the command is `sable mcp`
```

Over HTTP, the same MCP endpoint is `POST http://127.0.0.1:7480/mcp`
(`https://HOST:7480/mcp` in Docker, with `Authorization: Bearer TOKEN`
and the TLS trust setup above). See
[AGENTS.md](../AGENTS.md) for the tools and conventions, and [api.md](api.md)
for the HTTP API.

## Your own app

`sable run MyApp.app` takes an arm64 iOS Simulator build: an `.app`, or a
`.zip`/`.ipa` holding one. The built-in runtime runs only apps written against
Sable's UIKit subset, as FirstFrame is. Real UIKit and SwiftUI apps need
Apple's iOS runtime, imported from your own Xcode, and run on Linux arm64.
[support-matrix.md](support-matrix.md) lists exactly what works there, and
[real-apps.md](real-apps.md) (`sable docs real-apps`) walks through it from
an empty machine.

```sh
# On a Mac: import the installed runtime. Sable builds its agent with Xcode and
# copies the iPhone device type. --reference uses the runtime in place;
# without it, the runtime is copied (16.6 GB, about 4 min).
sable runtime import "/path/to/iOS 27.2.simruntime" --reference --accept-apple-license

# On Linux arm64: bring the runtime (or a .xip that bundles one), the agent
# built on a Mac (scripts/build-sim-agent.sh) and a device type. Nothing from
# macOS itself: the three host libraries a simulator process loads from a
# Mac's /usr/lib/system are Sable's own (libsystem.md).
# The runtime can be the .simruntime or its RuntimeRoot; --device-type takes
# one NAME.simdevicetype or Xcode's whole DeviceTypes folder.
sable runtime import "/sim/iOS 27.2.simruntime" --reference \
  --agent /sim/libSableAgent.dylib --device-type /sim/DeviceTypes --accept-apple-license

sable devicetype ls                                    # iPhones and iPads from your Xcode
sable device create ios --type 'iPhone 17 Pro' --runtime 'iOS 27.2'   # --scale 1: much cheaper frames
sable run MyApp.app -d ios                             # first launch: 6-25 s to the first frame
sable tap 200 400 -d ios; sable type "hello" -d ios; sable swipe 200 600 200 200 -d ios
```

`--host-libs DIR` makes a runtime use other host libraries than Sable's own
([libsystem.md](libsystem.md)), to compare.
