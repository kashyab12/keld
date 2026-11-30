//! MCP tools `build` and `build_and_run` (docs/cli.md).
use crate::build::{self, Request};
use sabled::daemon::Daemon;
use sabled::error::ApiError;
use sabled::json::Json;
use sabled::store::Paths;
use std::path::PathBuf;
use std::sync::Arc;

const BUILD_PROPS: &str = r#""path": {"type": "string", "description": "Project on the Sable host: a directory, .xcworkspace, .xcodeproj or SwiftPM package (default: the daemon's working directory)."}, "scheme": {"type": "string", "description": "Xcode scheme (default: the only one that runs an app)."}, "target": {"type": "string", "description": "Build this target instead of a scheme."}, "configuration": {"type": "string", "description": "Debug (default) or Release."}, "sdk": {"type": "string", "description": "Imported SDK id (default: the newest)."}, "clean": {"type": "boolean"}"#;

pub fn tools() -> Vec<Json> {
    let text = format!(
        r#"[{{"name": "build", "description": "Build an iOS app project (SwiftPM package, .xcodeproj or .xcworkspace) on this host into a signed iOS Simulator .app (arm64). Returns the .app path, bundle id, build time and warnings; on failure, the compiler's errors.", "inputSchema": {{"type": "object", "properties": {{{BUILD_PROPS}}}}}}},
{{"name": "build_and_run", "description": "Build the project like `build`, then install and launch the app on a phone and return a screenshot. Use this to go from source to a running app in one step.", "inputSchema": {{"type": "object", "properties": {{{BUILD_PROPS}, "phone": {{"type": "string", "description": "Device id or name. Default: a phone on the imported iOS runtime of the SDK's version (made if needed)."}}, "device": {{"type": "string", "description": "Device type, e.g. iPhone 17 Pro."}}, "ios": {{"type": "string", "description": "iOS version or runtime id, e.g. 27.2."}}, "engine": {{"type": "string", "enum": ["interp", "jit", "native"]}}, "screenshot": {{"type": "boolean", "description": "Return a screenshot after launch (default true)."}}, "format": {{"type": "string", "enum": ["png", "jpeg"]}}}}}}}}]"#
    );
    match Json::parse(&text) {
        Ok(Json::Arr(a)) => a,
        _ => Vec::new(),
    }
}

fn request(args: &Json) -> Request {
    Request {
        path: PathBuf::from(args.str("path").unwrap_or(".")),
        scheme: args.str("scheme").map(str::to_string),
        target: args.str("target").map(str::to_string),
        configuration: args.str("configuration").map(str::to_string),
        sdk: args.str("sdk").map(str::to_string),
        clean: args.bool("clean").unwrap_or(false),
        quiet: true,
        ..Default::default()
    }
}

pub fn call(d: &Arc<Daemon>, name: &str, args: &Json) -> Option<Result<Vec<Json>, ApiError>> {
    match name {
        "build" => Some((|| {
            let product = build::build(&Paths::from_env(), &request(args))?;
            Ok(vec![sabled::mcp::text_item(&product.json().to_string())])
        })()),
        "build_and_run" => Some((|| {
            let product = build::build(&Paths::from_env(), &request(args))?;
            let phone = args.str("phone");
            let ios = args.str("ios").map(str::to_string).or_else(|| {
                phone
                    .is_none()
                    .then(|| build::runtime_for(&Paths::from_env(), &product.sdk))
                    .flatten()
            });
            let run = d.run_on(
                &product.app,
                phone,
                args.str("engine"),
                args.str("device"),
                ios.as_deref(),
            )?;
            let id = run
                .get("device")
                .and_then(|x| x.str("id"))
                .unwrap_or("")
                .to_string();
            let out = Json::obj().set("build", product.json()).set("run", run);
            match sabled::mcp::with_shot(d, &id, args, out.clone()) {
                Ok(content) => Ok(content),
                // The app is built and running; this runtime cannot take a
                // screenshot yet. Say so instead of failing the whole call.
                Err(e) if e.code == "not_supported" => Ok(vec![sabled::mcp::text_item(
                    &out.set("screenshot", Json::obj().set("error", e.json()))
                        .to_string(),
                )]),
                Err(e) => Err(e),
            }
        })()),
        _ => None,
    }
}
