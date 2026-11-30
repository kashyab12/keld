//! Sable's product layer: `sabled` (devices, apps, HTTP/JSON API, MJPEG and
//! WebSocket streams, MCP) and the `sable` device/app commands.
//!
//! It drives the engine only through its process interface (`sable run` with
//! the frame ring and input FIFO, `sable sim`), one engine process per app.
//! No external crates, like the engine.
pub mod apple;
pub mod builds;
pub mod cli;
pub mod codec;
pub mod daemon;
pub mod devicetype;
pub mod error;
pub mod ext;
pub mod frame;
pub mod fuzz;
pub mod http;
pub mod instance;
pub mod json;
pub mod keys;
pub mod mcp;
pub mod plist;
pub mod runtime;
pub mod store;
pub mod tiles;
pub mod ws;
pub mod xip;
pub mod zip;
