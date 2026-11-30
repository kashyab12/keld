//! How other crates add `sable` subcommands, MCP tools and HTTP routes
//! without forking the CLI or the daemon. There is one `sable` binary:
//! `modules/sable/src/main.rs` registers every extension before dispatching,
//! and the daemon it starts (`sable daemon`, same binary) sees the same list.
//!
//! An extension crate (for example `modules/sable-build`, owning `sable sdk`
//! and `sable build`) depends on `sabled` for the shared pieces:
//! [`crate::apple`] (the Apple asset store and licence gate),
//! [`crate::cli::Client`] (talk to the daemon, starting it if needed),
//! [`crate::cli::run_app`] (what `sable run` does, for `--run`),
//! [`crate::daemon::Daemon::run`] and [`crate::mcp`]'s content helpers (for an
//! MCP tool that installs and launches what it built).
use crate::daemon::{Daemon, Reply};
use crate::error::ApiError;
use crate::http::Request;
use crate::json::Json;
use std::sync::{Arc, OnceLock};

pub trait Extension: Send + Sync {
    /// Top-level subcommands this extension owns, e.g. `["sdk", "build"]`.
    fn commands(&self) -> &'static [&'static str];
    /// Lines appended to `sable help` (already indented, no trailing newline).
    fn usage(&self) -> &'static str;
    /// Run `sable COMMAND ...`. `args[0]` is the program, `args[1]` the command.
    /// Exit status as for `sable`: 0 ok, 1 error, 2 usage, 3 not supported.
    fn run(&self, args: &[String]) -> i32;
    /// MCP tool definitions: `{"name", "description", "inputSchema"}`.
    fn mcp_tools(&self) -> Vec<Json> {
        Vec::new()
    }
    /// Handle an MCP tool call inside the daemon; `None` when not ours.
    fn mcp_call(
        &self,
        _daemon: &Arc<Daemon>,
        _name: &str,
        _args: &Json,
    ) -> Option<Result<Vec<Json>, ApiError>> {
        None
    }
    /// Handle an HTTP request the core routes did not match (conventionally
    /// under `/v1/<command>`); `None` when not ours.
    fn route(&self, _daemon: &Arc<Daemon>, _req: &Request) -> Option<Result<Reply, ApiError>> {
        None
    }
}

static EXTENSIONS: OnceLock<Vec<&'static dyn Extension>> = OnceLock::new();

/// Register every extension once, before `cli::dispatch`. Later calls are ignored.
pub fn register(extensions: Vec<&'static dyn Extension>) {
    let _ = EXTENSIONS.set(extensions);
}

pub fn all() -> &'static [&'static dyn Extension] {
    EXTENSIONS.get().map(Vec::as_slice).unwrap_or(&[])
}

pub fn for_command(command: &str) -> Option<&'static dyn Extension> {
    all()
        .iter()
        .copied()
        .find(|e| e.commands().contains(&command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Paths;

    struct Demo;
    impl Extension for Demo {
        fn commands(&self) -> &'static [&'static str] {
            &["demo"]
        }
        fn usage(&self) -> &'static str {
            "Demo:\n  sable demo                 says hello"
        }
        fn run(&self, _args: &[String]) -> i32 {
            7
        }
        fn mcp_tools(&self) -> Vec<Json> {
            vec![
                Json::obj()
                    .set("name", "demo_tool")
                    .set("description", "demo")
                    .set("inputSchema", Json::obj().set("type", "object")),
            ]
        }
        fn mcp_call(
            &self,
            _d: &Arc<Daemon>,
            name: &str,
            _args: &Json,
        ) -> Option<Result<Vec<Json>, ApiError>> {
            (name == "demo_tool").then(|| Ok(vec![crate::mcp::text_item("hello")]))
        }
        fn route(&self, _d: &Arc<Daemon>, req: &Request) -> Option<Result<Reply, ApiError>> {
            (req.path == "/v1/demo").then(|| Ok(Reply::Json(200, Json::obj().set("demo", true))))
        }
    }
    static DEMO: Demo = Demo;

    #[test]
    fn extensions_plug_into_cli_mcp_and_routes() {
        register(vec![&DEMO]);
        let args: Vec<String> = ["sable", "demo"].iter().map(|s| s.to_string()).collect();
        assert!(crate::cli::is_product(&args));
        assert_eq!(crate::cli::dispatch(&args), 7);
        assert!(crate::cli::usage().contains("sable demo"));
        let home = std::env::temp_dir().join(format!("sabled-ext-{}", std::process::id()));
        let d = Arc::new(Daemon::new(Paths { home: home.clone() }, None).unwrap());
        let list =
            crate::mcp::handle_message(&d, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
                .unwrap();
        assert!(list.contains("demo_tool") && list.contains("\"tap\""));
        let call = crate::mcp::handle_message(
            &d,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"demo_tool","arguments":{}}}"#,
        )
        .unwrap();
        assert!(
            call.contains("hello") && call.contains("\"isError\":false"),
            "{call}"
        );
        let _ = std::fs::remove_dir_all(home);
    }
}
