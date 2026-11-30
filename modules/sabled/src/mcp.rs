//! MCP server (JSON-RPC 2.0). Served by the daemon at `POST /mcp`; `sable mcp`
//! bridges stdio to it. Tool names and conventions follow what phone-sandbox
//! agents expect: coordinates and screenshots are in points, and every action
//! returns a fresh screenshot unless `screenshot: false`.
use crate::codec;
use crate::daemon::{self, Daemon};
use crate::error::ApiError;
use crate::json::Json;
use crate::runtime;
use std::path::Path;
use std::sync::Arc;

const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const PHONE: &str = r#""phone": {"type": "string", "description": "Device id or name. Optional when only one phone exists or is booted."}"#;
const SHOT: &str = r#""screenshot": {"type": "boolean", "description": "Return a fresh screenshot after the action (default true)."}, "format": {"type": "string", "enum": ["png", "jpeg"], "description": "Screenshot format (default png)."}, "frame": {"type": "boolean", "description": "Draw the phone's device frame around the screenshot."}, "touches": {"type": "boolean", "description": "Draw the last gesture's touch circles on it."}"#;

fn tools() -> Json {
    let text = format!(
        r#"[
 {{"name": "list_devices", "description": "What you can start: the runtimes on this host (the built-in sable-profile and any imported iOS runtime), their screen size in points, whether they are ready, and which actions each supports; plus device_types: every iPhone and iPad type imported from Xcode (screen, cutout, home button, the iOS versions it runs). Pass a type name and an iOS version to start_phone.", "inputSchema": {{"type": "object", "properties": {{}}}}}},
 {{"name": "list_phones", "description": "Phones (device instances) on this host: id, name, state, runtime, screen in points, the running app and its frame count, and per-action capabilities.", "inputSchema": {{"type": "object", "properties": {{}}}}}},
 {{"name": "start_phone", "description": "Turn a phone on and wait until it is ready. {{device, ios}} picks the device type and iOS runtime (\"iPhone 17 Pro\", \"27.2\"; list_devices lists them) and reuses a matching phone or makes one. Without arguments: the only phone, or a new one on the built-in sable-profile runtime.", "inputSchema": {{"type": "object", "properties": {{{PHONE}, "device": {{"type": "string", "description": "Device type, e.g. iPhone 17 Pro."}}, "ios": {{"type": "string", "description": "iOS version or runtime name, e.g. 27.2."}}, "runtime": {{"type": "string", "description": "Runtime id (alternative to ios)."}}, "engine": {{"type": "string", "enum": ["interp", "jit", "native"]}}}}}}}},
 {{"name": "set_keyboard_mode", "description": "Select the keyboard for the next app launch on a real-runtime phone. Software (default) shows a tappable iOS keyboard when a field is focused. Hardware hides it.", "inputSchema": {{"type": "object", "properties": {{{PHONE}, "mode": {{"type": "string", "enum": ["software", "hardware"]}}}}, "required": ["mode"]}}}},
 {{"name": "stop_phone", "description": "Turn a phone off (its running app is terminated).", "inputSchema": {{"type": "object", "properties": {{{PHONE}}}}}}},
 {{"name": "delete_phone", "description": "Delete a phone and everything installed on it.", "inputSchema": {{"type": "object", "properties": {{"phone": {{"type": "string", "description": "Device id or name (required: deleting is never implicit)."}}}}, "required": ["phone"]}}}},
 {{"name": "install_app", "description": "Install a simulator build: a path on the Sable host to an .app directory, or a .zip/.ipa containing one. Returns its bundle_id.", "inputSchema": {{"type": "object", "properties": {{"path": {{"type": "string"}}, {PHONE}}}, "required": ["path"]}}}},
 {{"name": "list_apps", "description": "Apps installed on a phone.", "inputSchema": {{"type": "object", "properties": {{{PHONE}}}}}}},
 {{"name": "launch_app", "description": "Launch an installed app (replacing the running one) and wait for its first frame.", "inputSchema": {{"type": "object", "properties": {{"bundle_id": {{"type": "string"}}, {PHONE}, {SHOT}}}, "required": ["bundle_id"]}}}},
 {{"name": "terminate_app", "description": "Quit the running app.", "inputSchema": {{"type": "object", "properties": {{"bundle_id": {{"type": "string"}}, {PHONE}}}}}}},
 {{"name": "uninstall_app", "description": "Remove an installed app.", "inputSchema": {{"type": "object", "properties": {{"bundle_id": {{"type": "string"}}, {PHONE}}}, "required": ["bundle_id"]}}}},
 {{"name": "screenshot", "description": "The screen as an image, in iOS points: the coordinates the touch tools take. Origin top-left. frame: true draws the device around it; touches: true marks the last gesture.", "inputSchema": {{"type": "object", "properties": {{{PHONE}, "format": {{"type": "string", "enum": ["png", "jpeg"]}}, "frame": {{"type": "boolean"}}, "touches": {{"type": "boolean"}}, "scale": {{"type": "number", "description": "Image pixels per point (default 1)."}}}}}}}},
 {{"name": "tap", "description": "Tap at (x, y) in points. Returns a fresh screenshot unless screenshot is false. Waits until the screen is still (at most 5 s); settle: false returns at the first frame after touch-down instead (for animating apps). latency_ms is touch-down to that frame.", "inputSchema": {{"type": "object", "properties": {{"x": {{"type": "number"}}, "y": {{"type": "number"}}, "settle": {{"type": "boolean"}}, {PHONE}, {SHOT}}}, "required": ["x", "y"]}}}},
 {{"name": "long_press", "description": "Touch down at (x, y) in points, hold for duration_ms (default 800), release.", "inputSchema": {{"type": "object", "properties": {{"x": {{"type": "number"}}, "y": {{"type": "number"}}, "duration_ms": {{"type": "number"}}, {PHONE}, {SHOT}}}, "required": ["x", "y"]}}}},
 {{"name": "swipe", "description": "Drag one finger from (start_x, start_y) to (end_x, end_y) in points over duration_ms (default 300), then lift after a short hold (no fling momentum).", "inputSchema": {{"type": "object", "properties": {{"start_x": {{"type": "number"}}, "start_y": {{"type": "number"}}, "end_x": {{"type": "number"}}, "end_y": {{"type": "number"}}, "duration_ms": {{"type": "number"}}, {PHONE}, {SHOT}}}, "required": ["start_x", "start_y", "end_x", "end_y"]}}}},
 {{"name": "pinch", "description": "Two-finger pinch centred on (x, y) in points: fingers move from 100 points apart to 100*scale apart over duration_ms (default 500). scale > 1 zooms in.", "inputSchema": {{"type": "object", "properties": {{"x": {{"type": "number"}}, "y": {{"type": "number"}}, "scale": {{"type": "number"}}, "duration_ms": {{"type": "number"}}, {PHONE}, {SHOT}}}, "required": ["x", "y", "scale"]}}}},
 {{"name": "rotate", "description": "Rotate the device: portrait, portrait_upside_down, landscape_left or landscape_right.", "inputSchema": {{"type": "object", "properties": {{"orientation": {{"type": "string", "enum": ["portrait", "portrait_upside_down", "landscape_left", "landscape_right"]}}, {PHONE}, {SHOT}}}, "required": ["orientation"]}}}},
 {{"name": "type_text", "description": "Type ASCII text (US keyboard layout) into the focused field, as hardware key presses. Supported where list_phones shows it (the imported iOS runtime with Sable's agent); otherwise not_supported.", "inputSchema": {{"type": "object", "properties": {{"text": {{"type": "string"}}, {PHONE}, {SHOT}}}, "required": ["text"]}}}},
 {{"name": "press_key", "description": "Press a key (return, delete, escape, tab, arrows...). Supported where list_phones shows it (the imported iOS runtime with Sable's agent); otherwise not_supported.", "inputSchema": {{"type": "object", "properties": {{"key": {{"type": "string"}}, {PHONE}, {SHOT}}}, "required": ["key"]}}}},
 {{"name": "press_button", "description": "Press a hardware button: home, lock, volume_up, volume_down. Supported where list_phones shows it (the imported iOS runtime with Sable's agent); otherwise not_supported.", "inputSchema": {{"type": "object", "properties": {{"button": {{"type": "string"}}, {PHONE}, {SHOT}}}, "required": ["button"]}}}},
 {{"name": "open_url", "description": "Open a URL on the phone. Not supported by any runtime yet: returns not_supported (list_phones shows capabilities).", "inputSchema": {{"type": "object", "properties": {{"url": {{"type": "string"}}, {PHONE}}}, "required": ["url"]}}}},
 {{"name": "get_logs", "description": "The phone's log since the most recent launch: the app's stdout/stderr, the engine's errors, and Sable's [sabled] launch/exit lines, newest last.", "inputSchema": {{"type": "object", "properties": {{{PHONE}, "tail": {{"type": "number", "description": "Lines (default 100)."}}, "all": {{"type": "boolean", "description": "Every launch on this phone, not just the latest."}}, "verbose": {{"type": "boolean", "description": "Include the engine's repeated 'unimplemented' lines (hidden by default, with a count)."}}}}}}}}
]"#
    );
    Json::parse(&text).expect("tool table is valid JSON")
}

fn rpc_error(id: &Json, code: i32, message: &str) -> Json {
    Json::obj().set("jsonrpc", "2.0").set("id", id.clone()).set(
        "error",
        Json::obj().set("code", code).set("message", message),
    )
}

/// Handle one JSON-RPC message (or batch). None for notifications.
pub fn handle_message(d: &Arc<Daemon>, text: &str) -> Option<String> {
    let msg = match Json::parse(text) {
        Ok(m) => m,
        Err(e) => return Some(rpc_error(&Json::Null, -32700, &e).to_string()),
    };
    if let Json::Arr(batch) = &msg {
        if batch.len() > 32 {
            return Some(
                rpc_error(&Json::Null, -32600, "batches are limited to 32 messages").to_string(),
            );
        }
        let replies: Vec<Json> = batch.iter().filter_map(|m| handle_one(d, m)).collect();
        return (!replies.is_empty()).then(|| Json::Arr(replies).to_string());
    }
    handle_one(d, &msg).map(|j| j.to_string())
}

fn handle_one(d: &Arc<Daemon>, msg: &Json) -> Option<Json> {
    let id = msg.get("id").cloned();
    let method = msg.str("method").unwrap_or("");
    let id = id?; // no id: a notification
    let params = msg.get("params").cloned().unwrap_or_else(Json::obj);
    let result = match method {
        "initialize" => {
            let asked = params.str("protocolVersion").unwrap_or(PROTOCOLS[0]);
            let version = if PROTOCOLS.contains(&asked) {
                asked
            } else {
                PROTOCOLS[0]
            };
            Json::obj()
                .set("protocolVersion", version)
                .set("capabilities", Json::obj().set("tools", Json::obj().set("listChanged", false)))
                .set(
                    "serverInfo",
                    Json::obj().set("name", "sable").set("version", crate::store::VERSION),
                )
                .set(
                    "instructions",
                    "Sable runs iOS simulator apps on this host. start_phone, install_app (a path to an .app, .zip or .ipa on the Sable host), launch_app, then screenshot and tap. Coordinates and screenshots are in points, origin top-left. Actions return a fresh screenshot. An action the phone's runtime cannot do yet returns an error starting with not_supported: do not retry it.",
                )
        }
        "ping" => Json::obj(),
        "tools/list" => {
            let mut all = tools();
            if let Json::Arr(list) = &mut all {
                for e in crate::ext::all() {
                    list.extend(e.mcp_tools());
                }
            }
            Json::obj().set("tools", all)
        }
        "resources/list" => Json::obj().set("resources", Json::Arr(vec![])),
        "prompts/list" => Json::obj().set("prompts", Json::Arr(vec![])),
        "tools/call" => {
            let name = params.str("name").unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(Json::obj);
            if !matches!(args, Json::Obj(_)) {
                return Some(rpc_error(
                    &id,
                    -32602,
                    "arguments must be a JSON object, e.g. {\"x\": 100, \"y\": 400}",
                ));
            }
            let known = tools()
                .as_array()
                .iter()
                .any(|t| t.str("name") == Some(name))
                || crate::ext::all()
                    .iter()
                    .any(|e| e.mcp_tools().iter().any(|t| t.str("name") == Some(name)));
            if !known {
                return Some(rpc_error(
                    &id,
                    -32602,
                    &format!("unknown tool {name:?}: tools/list shows the available tools"),
                ));
            }
            let schema = tools()
                .as_array()
                .iter()
                .chain(
                    crate::ext::all()
                        .iter()
                        .flat_map(|e| e.mcp_tools())
                        .collect::<Vec<_>>()
                        .iter(),
                )
                .find(|t| t.str("name") == Some(name))
                .and_then(|t| {
                    t.get("inputSchema")
                        .and_then(|s| s.get("properties"))
                        .cloned()
                });
            if let (Some(Json::Obj(props)), Json::Obj(given)) = (&schema, &args)
                && let Some(bad) = given.keys().find(|k| !props.contains_key(*k))
            {
                let allowed: Vec<&str> = props.keys().map(String::as_str).collect();
                let e = ApiError::invalid(format!("unknown argument {bad:?} for {name}"))
                    .hint(format!("{name} takes: {}", allowed.join(", ")));
                return Some(
                    Json::obj().set("jsonrpc", "2.0").set("id", id).set(
                        "result",
                        Json::obj()
                            .set("content", Json::Arr(vec![text_item(&e.to_string())]))
                            .set("isError", true),
                    ),
                );
            }
            match call(d, name, &args) {
                Ok(content) => {
                    // The text result is JSON: also give it as structuredContent.
                    let structured = content
                        .first()
                        .and_then(|c| c.str("text"))
                        .and_then(|t| Json::parse(t).ok())
                        .filter(|v| matches!(v, Json::Obj(_)));
                    let mut r = Json::obj()
                        .set("content", Json::Arr(content))
                        .set("isError", false);
                    if let Some(v) = structured {
                        r = r.set("structuredContent", v);
                    }
                    r
                }
                Err(e) => Json::obj()
                    .set("content", Json::Arr(vec![text_item(&e.to_string())]))
                    .set("isError", true),
            }
        }
        _ => {
            return Some(rpc_error(
                &id,
                -32601,
                &format!("method {method} not found"),
            ));
        }
    };
    Some(
        Json::obj()
            .set("jsonrpc", "2.0")
            .set("id", id)
            .set("result", result),
    )
}

/// A text content item.
pub fn text_item(text: &str) -> Json {
    Json::obj().set("type", "text").set("text", text)
}

/// Frame metadata plus the screen as an image content item (`format`: png | jpeg).
pub fn shot(d: &Daemon, id: &str, args: &Json) -> Result<Vec<Json>, ApiError> {
    let frame = d.screenshot(id)?;
    let format = args.str("format").unwrap_or("png");
    let look = daemon::Look::parse(None, Some(args))?;
    let spec = d.spec_for(id)?;
    let touches = d
        .running(id)
        .map(|a| a.recent_touches())
        .unwrap_or_default();
    let (bytes, mime, p) = daemon::encode_look(&spec, &frame, look, &touches, format, 80)?;
    let mut meta = daemon::frame_meta(&frame);
    if look.frame {
        meta = meta
            .set("image_width", p.w)
            .set("image_height", p.h)
            .set("screen_in_image", Json::obj().set("x", p.screen.0).set("y", p.screen.1).set("width", p.screen.2).set("height", p.screen.3))
            .set("note", "framed image: subtract screen_in_image x/y (and divide by the image scale) to get tap coordinates");
    }
    Ok(vec![
        text_item(&meta.to_string()),
        Json::obj()
            .set("type", "image")
            .set("data", codec::base64(&bytes))
            .set("mimeType", mime),
    ])
}

/// `out` as text, then a fresh screenshot unless `screenshot: false`.
pub fn with_shot(d: &Daemon, id: &str, args: &Json, out: Json) -> Result<Vec<Json>, ApiError> {
    if !args.bool("screenshot").unwrap_or(true) {
        return Ok(vec![text_item(&out.to_string())]);
    }
    let mut s = shot(d, id, args)?;
    // the action's result, with the screenshot's metadata (screen_in_image when framed)
    let meta = Json::parse(s[0].str("text").unwrap_or("{}")).unwrap_or_else(|_| Json::obj());
    s[0] = text_item(&out.set("screenshot", meta).to_string());
    Ok(s)
}

fn num(args: &Json, key: &str) -> Result<f64, ApiError> {
    match args.get(key) {
        Some(Json::Num(n)) => Ok(*n),
        Some(other) => Err(ApiError::invalid(format!(
            "{key} must be a number (points), not {}",
            match other {
                Json::Str(_) => "a string",
                Json::Bool(_) => "a boolean",
                Json::Arr(_) => "an array",
                _ => "an object",
            }
        ))),
        None => Err(ApiError::invalid(format!(
            "{key} (a number, in points) is required"
        ))),
    }
}
fn string<'a>(args: &'a Json, key: &str) -> Result<&'a str, ApiError> {
    args.str(key)
        .ok_or_else(|| ApiError::invalid(format!("{key} is required")))
}

fn call(d: &Arc<Daemon>, name: &str, args: &Json) -> Result<Vec<Json>, ApiError> {
    let phone = args.str("phone");
    let text = |j: Json| Ok(vec![text_item(&j.pretty())]);
    match name {
        "list_devices" => {
            let rts: Vec<Json> = runtime::list(&d.paths)
                .into_iter()
                .map(|r| {
                    let kind = r.str("kind").unwrap_or("profile").to_string();
                    let agent = r.str("agent").is_some();
                    r.set("capabilities", daemon::capabilities(&kind, agent))
                })
                .collect();
            let types: Vec<Json> = crate::devicetype::list(&d.paths)
                .iter()
                .map(crate::devicetype::json)
                .collect();
            text(
                Json::obj()
                    .set("runtimes", rts)
                    .set("device_types", types)
                    .set("host", crate::store::host_json())
                    .set("hint", "start_phone {device: \"iPhone 17 Pro\", ios: \"27.2\"} starts one; device types need an imported iOS runtime"),
            )
        }
        "list_phones" => text(d.list_devices()),
        "start_phone" => {
            // {device, ios} as iphone-sandbox has it: reuse a phone of that
            // type and runtime, or make one.
            let runtime_sel = args.str("ios").or(args.str("runtime"));
            let device = args.str("device");
            let id = match (phone, device.is_some() || runtime_sel.is_some()) {
                (Some(p), _) => match d.resolve(Some(p)) {
                    Ok(id) => id,
                    Err(e) if e.code == "not_found" => d
                        .create_device_typed(Some(p), runtime_sel, args.str("engine"), device)?
                        .str("id")
                        .unwrap_or("")
                        .to_string(),
                    Err(e) => return Err(e),
                },
                (None, true) => match d.find_device(device, runtime_sel) {
                    Some(id) => id,
                    None => d
                        .create_device_typed(None, runtime_sel, args.str("engine"), device)?
                        .str("id")
                        .unwrap_or("")
                        .to_string(),
                },
                (None, false) => match d.resolve(None) {
                    Ok(id) => id,
                    Err(e) if e.code == "not_found" => d
                        .create_device(None, None, args.str("engine"))?
                        .str("id")
                        .unwrap_or("")
                        .to_string(),
                    Err(e) => return Err(e),
                },
            };
            text(d.boot(&id)?)
        }
        "set_keyboard_mode" => {
            text(d.set_keyboard_mode(&d.resolve(phone)?, string(args, "mode")?)?)
        }
        "stop_phone" => text(d.shutdown(&d.resolve(phone)?)?),
        "delete_phone" => text(d.delete_device(&d.resolve(Some(string(args, "phone")?))?)?),
        "install_app" => {
            let id = d.resolve(phone)?;
            text(d.install(&id, Path::new(string(args, "path")?))?)
        }
        "list_apps" => text(d.list_apps(&d.resolve(phone)?)?),
        "launch_app" => {
            let id = d.resolve(phone)?;
            let out = d.launch(&id, string(args, "bundle_id")?)?;
            let kind_ok = d
                .get_device(&id)?
                .get("capabilities")
                .and_then(|c| c.get("screenshot"))
                .and_then(|s| s.bool("supported"))
                == Some(true);
            if kind_ok {
                with_shot(d, &id, args, out)
            } else {
                text(out)
            }
        }
        "terminate_app" => {
            let id = d.resolve(phone)?;
            text(d.terminate(&id, args.str("bundle_id"))?)
        }
        "uninstall_app" => {
            let id = d.resolve(phone)?;
            text(d.uninstall(&id, string(args, "bundle_id")?)?)
        }
        "screenshot" => shot(d, &d.resolve(phone)?, args),
        "tap" => {
            let id = d.resolve(phone)?;
            let settle = args.bool("settle").unwrap_or(true);
            let out = d.tap_with(&id, num(args, "x")?, num(args, "y")?, settle)?;
            with_shot(d, &id, args, out)
        }
        "long_press" => {
            let id = d.resolve(phone)?;
            let ms = args.num("duration_ms").unwrap_or(800.0).max(0.0) as u64;
            let out = d.long_press(&id, num(args, "x")?, num(args, "y")?, ms)?;
            with_shot(d, &id, args, out)
        }
        "swipe" => {
            let id = d.resolve(phone)?;
            let ms = args.num("duration_ms").unwrap_or(300.0).max(0.0) as u64;
            let out = d.swipe(
                &id,
                (num(args, "start_x")?, num(args, "start_y")?),
                (num(args, "end_x")?, num(args, "end_y")?),
                ms,
            )?;
            with_shot(d, &id, args, out)
        }
        "pinch" => {
            let id = d.resolve(phone)?;
            let ms = args.num("duration_ms").unwrap_or(500.0).max(0.0) as u64;
            let out = d.pinch(
                &id,
                num(args, "x")?,
                num(args, "y")?,
                num(args, "scale")?,
                ms,
            )?;
            with_shot(d, &id, args, out)
        }
        "type_text" => {
            let id = d.resolve(phone)?;
            let out = d.type_text(&id, string(args, "text")?)?;
            with_shot(d, &id, args, out)
        }
        "press_key" => {
            let id = d.resolve(phone)?;
            let out = d.press_key(&id, string(args, "key")?)?;
            with_shot(d, &id, args, out)
        }
        "press_button" => {
            let id = d.resolve(phone)?;
            let out = d.press_button(&id, string(args, "button")?)?;
            with_shot(d, &id, args, out)
        }
        "rotate" => {
            let id = d.resolve(phone)?;
            let out = d.rotate(&id, string(args, "orientation")?)?;
            with_shot(d, &id, args, out)
        }
        "open_url" => {
            let id = d.resolve(phone)?;
            text(d.unsupported(&id, name)?)
        }
        "get_logs" => {
            let id = d.resolve(phone)?;
            let tail = args.num("tail").unwrap_or(100.0).max(1.0) as usize;
            let all = args.bool("all").unwrap_or(false);
            Ok(vec![text_item(&d.logs(
                &id,
                tail,
                all,
                args.bool("verbose").unwrap_or(false),
            )?)])
        }
        _ => crate::ext::all()
            .iter()
            .find_map(|e| e.mcp_call(d, name, args))
            .unwrap_or_else(|| Err(ApiError::not_found(format!("no tool {name}")))),
    }
}
