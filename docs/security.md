# Security of the product layer

`sabled` is a network daemon whose parsers are written by hand: HTTP, JSON,
plist, zip/inflate, xar/pbzx/cpio and WebSocket. Every one of them treats its
input as hostile. This page lists the limits, where each is enforced, and how
the parsers are fuzzed. Guest code runs under the engine's own seccomp
confinement ([real-runtime.md](real-runtime.md), [native-arm.md](native-arm.md)),
which is not covered here. Sable has not been audited as a security boundary
for hostile apps.

## Exposure

- **Loopback by default.** `sabled` listens on `127.0.0.1:7480`.
- **Any other address needs a bearer token,** or the daemon refuses to start:
  set `SABLE_TOKEN` (16 or more characters), or pass `--token generate` to
  write a random one to `$SABLE_HOME/token` (mode 0600). The token is compared
  in constant time, and only `GET /v1/health` is open without it.
- **Only loopback peers may name host paths.** Install-from-path, runtime
  import and `/v1/run` are refused (403) for any other peer, which uploads the
  `.zip`/`.ipa` instead. `SABLE_ALLOW_REMOTE_PATHS=1` lifts this.
- **At most 256 connections** are served at once; beyond that, clients get 503.

## Limits

| Input | Limit | Code |
|---|---|---|
| HTTP request line, each header line | 8 KiB | `http::limits` |
| HTTP headers | 64 headers, 32 KiB, all within 10 s | `http::limits` |
| HTTP body held in memory (JSON, MCP) | 1 MiB; larger bodies get 413 | `http::limits::BODY` |
| App upload (`.zip`/`.ipa` body) | 4 GiB, spooled to `$SABLE_HOME/spool` and removed after the request | `http::limits::UPLOAD` |
| HTTP framing | `Content-Length` only (chunked gets 411); no duplicate length/host/auth headers, no folded headers, HTTP/1.0 or 1.1 | `http::parse_request` |
| JSON | nesting depth 64; finite numbers only | `json.rs` |
| MCP batch | 32 messages | `mcp.rs` |
| Plist | 16 MiB input, depth 32, 200,000 values, 64 MiB of produced text (binary plists can share references, so a small file could expand exponentially), checked lengths and offsets | `plist.rs` |
| Info.plist | 1 MiB, a regular file in the bundle | `daemon::read_app` |
| App executable | a regular file in the bundle (not a symlink), arm64 Mach-O | `daemon::read_app` |
| Zip | 100,000 entries; 8 GiB expanded in all, 2 GiB per entry; at most 1000x expansion for any entry over 1 MiB; no overlapping entries (quine/overlap bombs); no duplicate names; relative names without `..`, NUL or `\`; symlinks relative and inside the bundle, and nothing written through them; files created exclusively with mode 0644/0755; no zip64, encryption or multi-disk | `zip.rs` |
| Inflate | output bounded by the caller's expected size | `codec::inflate` |
| `.xip` | xar TOC at most 64 MiB, pbzx chunks at most 256 MiB, cpio names at most 4 KiB; the same path rules as zip; only selected paths are written | `xip.rs` |
| WebSocket client frames | masked, unfragmented, reserved bits clear, at most 64 KiB; control frames at most 125 bytes; key at most 64 bytes | `ws.rs` |
| Tap / long press | inside the screen; hold at most 10 s; waits at most 10 s for frames | `daemon.rs` |

## Fuzzing

`modules/sabled/src/fuzz.rs` is a deterministic mutational fuzzer that needs no
external crates or nightly toolchain. It starts from a seed corpus per target
and applies byte-level mutations: bit flips, interesting integers, inserts,
deletes, duplication, splicing and truncation. An input that produces a new
kind of outcome joins the corpus. Each target also checks invariants: JSON,
plist, base64 and deflate round trips; zip extraction staying inside its
directory with no setuid bits; PNG IDAT inflating to the right size; JPEG
markers. Panics, invariant failures and inputs slower than 2 s are failures,
and the failing input is saved.

Targets: `json`, `plist`, `inflate`, `zip`, `http`, `websocket`, `mcp`,
`base64`, `percent`, `png`, `jpeg`, `names`.

```sh
# Catch integer overflow too:
CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true \
  cargo run --release -p sabled --example fuzz -- all --seconds 60
```

`cargo test -p sabled` runs every target briefly with a fixed seed. It also
checks that the fuzzer finds a planted bug (the `canary` target), so a broken
harness cannot pass silently.

Results so far, with overflow checks on:

- macOS arm64, 90 s per target: about 570 million executions, no failures.
- linux/arm64 Docker, 30 s per target: about 237 million executions, no failures.

The fuzzer's feedback is coarse: it counts distinct outcomes, without
coverage instrumentation. The fixes made in this hardening pass came from
review: overflowing plist length arithmetic, exponential plist reference
expansion, zip overlap and symlink cases, unbounded in-memory bodies, chunked
bodies. Coverage-guided fuzzing (cargo-fuzz on nightly) is a sensible next
step.
