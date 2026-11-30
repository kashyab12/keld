# sabled

Sable's product layer: the device daemon (`sabled`, or `sable daemon`), the
`sable` device and app commands, the HTTP/JSON API, MJPEG and WebSocket
streams, and the MCP server. It drives the engine (`modules/sable`) only
through its process interface. It has no external dependencies.

- [Quick start](../../docs/quickstart.md)
- [API and MCP reference](../../docs/api.md)
- [Support matrix](../../docs/support-matrix.md)
- [Deploying](../../docs/deploy.md)
- [AGENTS.md](../../AGENTS.md)
- [CLI and crate layout, extensions, Apple asset store](../../docs/cli.md)

| File | Role |
|---|---|
| `daemon.rs` | devices, apps, capabilities, HTTP routes, MJPEG, WebSocket |
| `instance.rs` | one engine process per app: input FIFO, frame ring, exit |
| `mcp.rs` | MCP tools over JSON-RPC |
| `cli.rs` | `sable` commands; starts the daemon on demand |
| `runtime.rs` | built-in profile runtime; importing Apple's runtime |
| `apple.rs` | the shared `$SABLE_HOME/apple` store, the licence gate, `.xip`/Xcode.app resolution |
| `ext.rs` | the `Extension` trait other crates use for commands, MCP tools and routes |
| `codec.rs`, `http.rs`, `json.rs`, `plist.rs`, `zip.rs` | small self-contained formats |
