//! End to end through the product layer: a real `sable daemon` process drives
//! FirstFrame (SDK-free build of the original app, committed in fixtures) via
//! the frame ring and input FIFO. HTTP API, MCP, WebSocket, MJPEG and the CLI.
use sabled::codec;
use sabled::http;
use sabled::json::Json;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_sable");
const RED: [u8; 4] = [0, 0, 255, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

struct Daemon {
    child: Child,
    addr: String,
    home: PathBuf,
}
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = http::request(
            &self.addr,
            "POST",
            "/v1/shutdown",
            "",
            &[],
            None,
            Some(Duration::from_secs(5)),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("MAKO_THREAD_SCRATCH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("sable-dx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start(name: &str) -> Daemon {
    start_with(name, None)
}

fn start_with(name: &str, token: Option<&str>) -> Daemon {
    let home = scratch(name);
    // The default engine is the host's fastest: native on Linux arm64, jit on
    // Linux x86_64, interp elsewhere.
    let mut cmd = Command::new(BIN);
    cmd.args(["daemon", "--listen", "127.0.0.1:0"])
        .env("SABLE_HOME", &home)
        .env("SABLE_QUIET", "1")
        .env_remove("SABLE_ENGINE")
        .env_remove("SABLE_TOKEN");
    if let Some(t) = token {
        cmd.env("SABLE_TOKEN", t);
    }
    let child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut d = Daemon {
        child,
        addr: String::new(),
        home,
    };
    let state = d.home.join("sabled.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    while d.addr.is_empty() {
        if let Ok(text) = std::fs::read_to_string(&state)
            && let Ok(v) = Json::parse(&text)
        {
            d.addr = v.str("addr").unwrap().to_string();
        }
        assert!(Instant::now() < deadline, "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    d
}

fn call(d: &Daemon, method: &str, path: &str, body: Option<Json>) -> (u16, Json) {
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let r = http::request(
        &d.addr,
        method,
        path,
        "application/json",
        b.as_bytes(),
        None,
        Some(Duration::from_secs(60)),
    )
    .unwrap();
    let status = r.status;
    let bytes = r.body().unwrap();
    (
        status,
        Json::parse(&String::from_utf8_lossy(&bytes)).unwrap_or(Json::Null),
    )
}

fn ok(d: &Daemon, method: &str, path: &str, body: Option<Json>) -> Json {
    let (status, v) = call(d, method, path, body);
    assert!(status < 300, "{method} {path}: {status} {}", v.pretty());
    v
}

fn make_app(dir: &Path, name: &str, exe: &Path, plist: &[u8]) -> PathBuf {
    let app = dir.join(format!("{name}.app"));
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("Info.plist"), plist).unwrap();
    std::fs::copy(exe, app.join("FirstFrame")).unwrap();
    app
}

fn firstframe(dir: &Path) -> PathBuf {
    make_app(
        dir,
        "FirstFrame",
        &fixtures().join("bin/firstframe/FirstFrame-Os-llvm"),
        &std::fs::read(fixtures().join("apps/FirstFrame/Info.bplist")).unwrap(),
    )
}

/// Raw BGRA screenshot; checks every pixel is `color`.
fn screen_is(d: &Daemon, dev: &str, color: [u8; 4]) -> u64 {
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/devices/{dev}/screenshot?format=raw"),
        "",
        &[],
        None,
        None,
    )
    .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(
        r.headers.get("x-sable-width").map(String::as_str),
        Some("390")
    );
    assert_eq!(
        r.headers.get("x-sable-height").map(String::as_str),
        Some("844")
    );
    let frame: u64 = r.headers["x-sable-frame"].parse().unwrap();
    let px = r.body().unwrap();
    assert_eq!(px.len(), 390 * 844 * 4);
    assert!(
        px.as_chunks::<4>().0.iter().all(|p| *p == color),
        "frame {frame} is not uniformly {color:?}"
    );
    frame
}

/// Decode our own PNG (filter Up) and return its first pixel and dimensions.
fn png_pixels(png: &[u8]) -> (u32, u32, Vec<u8>) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let (mut at, mut idat, mut wh) = (8, Vec::new(), (0, 0));
    while at < png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind = &png[at + 4..at + 8];
        let body = &png[at + 8..at + 8 + len];
        let crc = u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap());
        assert_eq!(codec::crc32(&png[at + 4..at + 8 + len]), crc, "chunk CRC");
        if kind == b"IHDR" {
            wh = (
                u32::from_be_bytes(body[..4].try_into().unwrap()),
                u32::from_be_bytes(body[4..8].try_into().unwrap()),
            );
        } else if kind == b"IDAT" {
            idat.extend_from_slice(body);
        }
        at += 12 + len;
    }
    let raw = codec::inflate(&idat[2..idat.len() - 4], 1 << 24).unwrap();
    let stride = wh.0 as usize * 4;
    let mut out = Vec::new();
    let mut prev = vec![0u8; stride];
    for row in raw.chunks_exact(stride + 1) {
        assert_eq!(row[0], 2, "filter Up");
        let cur: Vec<u8> = row[1..]
            .iter()
            .zip(&prev)
            .map(|(a, b)| a.wrapping_add(*b))
            .collect();
        out.extend_from_slice(&cur);
        prev = cur;
    }
    (wh.0, wh.1, out)
}

#[test]
fn firstframe_end_to_end_over_http_mcp_and_websocket() {
    let d = start("e2e");
    let apps = d.home.join("bundles");
    let app = firstframe(&apps);

    let info = ok(&d, "GET", "/v1/info", None);
    assert!(info.str("profile_providers").is_some(), "{}", info.pretty());

    // `sable run`: device created, booted, app installed and launched to frame 1.
    let run = ok(
        &d,
        "POST",
        "/v1/run",
        Some(Json::obj().set("path", app.display().to_string())),
    );
    let dev = run.get("device").unwrap().str("id").unwrap().to_string();
    assert_eq!(
        run.get("app").unwrap().str("bundle_id"),
        Some("dev.sable.FirstFrame")
    );
    assert!(run.get("launch").unwrap().num("frames").unwrap() >= 1.0);
    let f1 = screen_is(&d, &dev, RED);

    // Tap the left half: began and ended each present a frame; the screen turns blue.
    let tap = ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(Json::obj().set("x", 100.5).set("y", 400)),
    );
    assert_eq!(tap.num("frames_presented"), Some(2.0), "{}", tap.pretty());
    assert_eq!(tap.bool("settled"), Some(true));
    // touch-down to the next presented frame
    assert!(
        tap.num("latency_ms")
            .is_some_and(|l| (0.0..10_000.0).contains(&l)),
        "{}",
        tap.pretty()
    );
    let f2 = screen_is(&d, &dev, BLUE);
    assert_eq!(f2, f1 + 2);
    // settle: false returns at the first frame after touch-down
    let quick = ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(
            Json::obj()
                .set("x", 100.5)
                .set("y", 400)
                .set("settle", false),
        ),
    );
    assert_eq!(quick.bool("settled"), Some(false), "{}", quick.pretty());
    assert!(quick.num("frames_presented").is_some_and(|n| n >= 1.0));
    assert!(quick.num("latency_ms").is_some());
    screen_is(&d, &dev, BLUE);

    // Right half with a fresh screenshot in the reply (PNG, points).
    let tap = ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(
            Json::obj()
                .set("x", 300)
                .set("y", 100)
                .set("screenshot", true),
        ),
    );
    let shot = tap.get("screenshot").unwrap();
    assert_eq!(shot.num("width"), Some(390.0));
    let png = codec::base64_decode(shot.str("data").unwrap()).unwrap();
    let (w, h, px) = png_pixels(&png);
    assert_eq!((w, h), (390, 844));
    assert!(
        px.as_chunks::<4>().0.iter().all(|p| *p == [0, 255, 0, 255]),
        "PNG is RGBA green"
    );
    screen_is(&d, &dev, GREEN);

    // Off-screen points and unsupported actions are refused, never faked.
    let (s, e) = call(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(Json::obj().set("x", 390).set("y", 1)),
    );
    assert_eq!(s, 400, "{}", e.pretty());
    for op in ["swipe", "type", "key", "button", "open_url"] {
        let (s, e) = call(
            &d,
            "POST",
            &format!("/v1/devices/{dev}/{op}"),
            Some(Json::obj()),
        );
        assert_eq!(s, 501, "{op}");
        assert_eq!(e.get("error").unwrap().str("code"), Some("not_supported"));
    }

    // JPEG screenshot.
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/devices/{dev}/screenshot?format=jpeg"),
        "",
        &[],
        None,
        None,
    )
    .unwrap();
    let jpeg = r.body().unwrap();
    assert_eq!(&jpeg[..2], &[0xff, 0xd8]);

    // MCP: initialize, list tools, tap with screenshot, unsupported tool.
    let rpc = |id: u32, method: &str, params: Json| {
        let msg = Json::obj()
            .set("jsonrpc", "2.0")
            .set("id", id)
            .set("method", method)
            .set("params", params);
        let r = http::request(
            &d.addr,
            "POST",
            "/mcp",
            "application/json",
            msg.to_string().as_bytes(),
            None,
            None,
        )
        .unwrap();
        Json::parse(&String::from_utf8_lossy(&r.body().unwrap())).unwrap()
    };
    let init = rpc(
        1,
        "initialize",
        Json::obj().set("protocolVersion", "2025-06-18"),
    );
    assert_eq!(
        init.get("result").unwrap().str("protocolVersion"),
        Some("2025-06-18")
    );
    let note = Json::obj()
        .set("jsonrpc", "2.0")
        .set("method", "notifications/initialized");
    let r = http::request(
        &d.addr,
        "POST",
        "/mcp",
        "application/json",
        note.to_string().as_bytes(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(r.status, 202);
    let tools = rpc(2, "tools/list", Json::obj());
    let names: Vec<&str> = tools
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .iter()
        .filter_map(|t| t.str("name"))
        .collect();
    for want in [
        "list_phones",
        "start_phone",
        "install_app",
        "launch_app",
        "screenshot",
        "tap",
        "swipe",
        "type_text",
        "get_logs",
    ] {
        assert!(names.contains(&want), "{want} missing from {names:?}");
    }
    let tap = rpc(
        3,
        "tools/call",
        Json::obj()
            .set("name", "tap")
            .set("arguments", Json::obj().set("x", 10).set("y", 10)),
    );
    let res = tap.get("result").unwrap();
    assert_eq!(res.bool("isError"), Some(false), "{}", res.pretty());
    let content = res.get("content").unwrap().as_array();
    let image = content
        .iter()
        .find(|c| c.str("type") == Some("image"))
        .expect("tap returns a screenshot");
    assert_eq!(image.str("mimeType"), Some("image/png"));
    let (_, _, px) = png_pixels(&codec::base64_decode(image.str("data").unwrap()).unwrap());
    assert_eq!(&px[..4], &[0, 0, 255, 255], "left-half tap: blue in RGBA");
    let typed = rpc(
        4,
        "tools/call",
        Json::obj()
            .set("name", "type_text")
            .set("arguments", Json::obj().set("text", "x")),
    );
    let res = typed.get("result").unwrap();
    assert_eq!(res.bool("isError"), Some(true));
    assert!(
        res.get("content").unwrap().as_array()[0]
            .str("text")
            .unwrap()
            .starts_with("not_supported")
    );

    // WebSocket: a binary JPEG frame on connect; a text tap gets a result and a new frame.
    let mut ws = std::net::TcpStream::connect(&d.addr).unwrap();
    ws.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(ws, "GET /v1/devices/{dev}/ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        ws.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    let head = String::from_utf8(head).unwrap();
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(
        head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "RFC 6455 accept key: {head}"
    );
    let read_msg = |ws: &mut std::net::TcpStream| -> (u8, Vec<u8>) {
        let mut h = [0u8; 2];
        ws.read_exact(&mut h).unwrap();
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut l = [0u8; 2];
            ws.read_exact(&mut l).unwrap();
            len = u16::from_be_bytes(l) as u64;
        } else if len == 127 {
            let mut l = [0u8; 8];
            ws.read_exact(&mut l).unwrap();
            len = u64::from_be_bytes(l);
        }
        let mut p = vec![0u8; len as usize];
        ws.read_exact(&mut p).unwrap();
        (h[0] & 0x0f, p)
    };
    let (op, first) = read_msg(&mut ws);
    assert_eq!(op, 2);
    assert_eq!(&first[..2], &[0xff, 0xd8]);
    let msg = br#"{"type":"tap","x":350,"y":800}"#;
    let mask = [1u8, 2, 3, 4];
    let mut frame = vec![0x81, 0x80 | msg.len() as u8];
    frame.extend(mask);
    frame.extend(msg.iter().enumerate().map(|(i, c)| c ^ mask[i % 4]));
    ws.write_all(&frame).unwrap();
    let (mut got_text, mut got_frames) = (false, 0);
    while !(got_text && got_frames >= 1) {
        let (op, p) = read_msg(&mut ws);
        match op {
            1 => {
                let v = Json::parse(&String::from_utf8_lossy(&p)).unwrap();
                assert_eq!(v.str("type"), Some("result"), "{}", v.pretty());
                got_text = true;
            }
            2 => got_frames += 1,
            _ => {}
        }
    }
    drop(ws);
    screen_is(&d, &dev, GREEN);

    // MJPEG: two parts from the current frame onward.
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/devices/{dev}/stream?frames=1"),
        "",
        &[],
        None,
        Some(Duration::from_secs(30)),
    )
    .unwrap();
    assert!(r.headers["content-type"].starts_with("multipart/x-mixed-replace"));
    let body = r.body().unwrap();
    assert!(body.starts_with(b"--sableframe\r\nContent-Type: image/jpeg"));

    // Logs, terminate (quit event, exit 0), relaunch.
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/devices/{dev}/logs"),
        "",
        &[],
        None,
        None,
    )
    .unwrap();
    let logs = String::from_utf8(r.body().unwrap()).unwrap();
    assert!(
        logs.contains("[sabled] launch dev.sable.FirstFrame"),
        "{logs}"
    );
    let t = ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps/dev.sable.FirstFrame/terminate"),
        None,
    );
    let exit = t.str("exit").unwrap_or("");
    assert!(
        exit.contains("stopped by sabled") && exit.ends_with("exit 0"),
        "{}",
        t.pretty()
    );
    let (s, _) = call(&d, "GET", &format!("/v1/devices/{dev}/screenshot"), None);
    assert_eq!(s, 409);
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps/dev.sable.FirstFrame/launch"),
        None,
    );
    screen_is(&d, &dev, RED);
}

#[test]
fn installs_validate_bundles_and_launch_failures_report_the_engine_error() {
    let d = start("install");
    let dev = ok(
        &d,
        "POST",
        "/v1/devices",
        Some(Json::obj().set("name", "t1")),
    )
    .str("id")
    .unwrap()
    .to_string();
    let apps = d.home.join("bundles");
    std::fs::create_dir_all(&apps).unwrap();

    // No Info.plist.
    let empty = apps.join("Empty.app");
    std::fs::create_dir_all(&empty).unwrap();
    let (s, e) = call(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps"),
        Some(Json::obj().set("path", empty.display().to_string())),
    );
    assert_eq!(s, 400, "{}", e.pretty());

    // XML Info.plist naming a file that is not Mach-O.
    let xml = br#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.sable.Bad</string><key>CFBundleExecutable</key><string>FirstFrame</string></dict></plist>"#;
    let bad = apps.join("bad");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("x"), b"#!/bin/sh\n").unwrap();
    let not_macho = make_app(&bad, "Bad", &bad.join("x"), xml);
    let (s, e) = call(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps"),
        Some(Json::obj().set("path", not_macho.display().to_string())),
    );
    assert_eq!(s, 400, "{}", e.pretty());

    // A real Mach-O that is not a UI app: it exits before presenting a frame.
    let hello = make_app(
        &apps.join("h"),
        "Hello",
        &fixtures().join("bin/hello.macho"),
        &xml.replace_bytes(b"dev.sable.Bad", b"dev.sable.Hello"),
    );
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps"),
        Some(Json::obj().set("path", hello.display().to_string())),
    );
    let (s, e) = call(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps/dev.sable.Hello/launch"),
        None,
    );
    assert_eq!(s, 422, "{}", e.pretty());
    assert_eq!(e.get("error").unwrap().str("code"), Some("app_failed"));

    // An XML Info.plist works too: the daemon converts it for the engine.
    let plist = sabled::plist::parse(
        &std::fs::read(fixtures().join("apps/FirstFrame/Info.bplist")).unwrap(),
    )
    .unwrap();
    let mut xml_ff = String::from("<?xml version=\"1.0\"?><plist version=\"1.0\">");
    to_xml(&plist, &mut xml_ff);
    xml_ff.push_str("</plist>");
    let ff = make_app(
        &apps.join("x"),
        "FirstFrame",
        &fixtures().join("bin/firstframe/FirstFrame-Os-llvm"),
        xml_ff.as_bytes(),
    );
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps"),
        Some(Json::obj().set("path", ff.display().to_string())),
    );
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps/dev.sable.FirstFrame/launch"),
        None,
    );
    screen_is(&d, &dev, RED);

    // A zip upload (made by Python's zipfile, deflated) installs the same bundle.
    let zip = apps.join("FirstFrame.zip");
    let made = Command::new("python3")
        .arg("-c")
        .arg("import sys, zipfile, os\nz = zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED)\nfor root, _, files in os.walk(sys.argv[2]):\n    for f in files:\n        p = os.path.join(root, f); z.write(p, os.path.relpath(p, os.path.dirname(sys.argv[2])))\nz.close()")
        .arg(&zip)
        .arg(&ff)
        .status();
    if made.is_ok_and(|s| s.success()) {
        let data = std::fs::read(&zip).unwrap();
        let r = http::request(
            &d.addr,
            "POST",
            &format!("/v1/devices/{dev}/apps"),
            "application/zip",
            &data,
            None,
            None,
        )
        .unwrap();
        let status = r.status;
        let body = String::from_utf8_lossy(&r.body().unwrap()).into_owned();
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("dev.sable.FirstFrame"));
    } else {
        eprintln!("python3 unavailable: zip upload not exercised");
    }

    // Imported-runtime devices: an unknown runtime is refused; a profile device
    // has no import requirement.
    let (s, _) = call(
        &d,
        "POST",
        "/v1/devices",
        Some(Json::obj().set("runtime", "ios-99.0-x")),
    );
    assert_eq!(s, 404);
    let (s, e) = call(
        &d,
        "POST",
        "/v1/runtimes/import",
        Some(Json::obj().set("path", "/nonexistent")),
    );
    assert_eq!(s, 412, "licence must be accepted first: {}", e.pretty());
}

trait ReplaceBytes {
    fn replace_bytes(&self, from: &[u8], to: &[u8]) -> Vec<u8>;
}
impl ReplaceBytes for [u8] {
    fn replace_bytes(&self, from: &[u8], to: &[u8]) -> Vec<u8> {
        let at = self.windows(from.len()).position(|w| w == from).unwrap();
        [&self[..at], to, &self[at + from.len()..]].concat()
    }
}

fn to_xml(v: &Json, out: &mut String) {
    match v {
        Json::Obj(m) => {
            out.push_str("<dict>");
            for (k, v) in m {
                out.push_str(&format!("<key>{k}</key>"));
                to_xml(v, out);
            }
            out.push_str("</dict>");
        }
        Json::Arr(a) => {
            out.push_str("<array>");
            a.iter().for_each(|v| to_xml(v, out));
            out.push_str("</array>");
        }
        Json::Str(s) => out.push_str(&format!("<string>{s}</string>")),
        Json::Bool(b) => out.push_str(if *b { "<true/>" } else { "<false/>" }),
        Json::Num(n) => out.push_str(&format!("<integer>{n}</integer>")),
        Json::Null => {}
    }
}

#[test]
fn runtime_import_copies_only_what_sable_needs() {
    // A stand-in RuntimeRoot with no Apple bytes: the layout import looks for.
    let dir = scratch("runtime");
    let rt = dir.join("iOS 99.0.simruntime/Contents/Resources/RuntimeRoot");
    for p in [
        "usr/lib",
        "System/Library/CoreServices",
        "Applications/Safari.app",
        "System/Library/Caches/com.apple.dyld",
    ] {
        std::fs::create_dir_all(rt.join(p)).unwrap();
    }
    std::fs::write(rt.join("usr/lib/dyld_sim"), b"stand-in").unwrap();
    std::fs::write(rt.join("Applications/Safari.app/Safari"), b"stand-in").unwrap();
    std::fs::write(
        rt.join("System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64"),
        b"stand-in",
    )
    .unwrap();
    std::os::unix::fs::symlink("dyld_sim", rt.join("usr/lib/dyld_link")).unwrap();
    std::fs::write(
        rt.join("System/Library/CoreServices/SystemVersion.plist"),
        br#"<?xml version="1.0"?><plist version="1.0"><dict><key>ProductVersion</key><string>99.0</string><key>ProductBuildVersion</key><string>99A1</string></dict></plist>"#,
    )
    .unwrap();
    let libs = dir.join("hostlib");
    std::fs::create_dir_all(&libs).unwrap();
    for l in sabled::runtime::HOST_LIBS {
        std::fs::write(libs.join(l), b"stand-in").unwrap();
    }
    let home = dir.join("home");
    let run = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("SABLE_HOME", &home)
            .env_remove("SABLE_ACCEPT_APPLE_LICENSE")
            .output()
            .unwrap()
    };
    let simruntime = dir.join("iOS 99.0.simruntime");
    let refused = run(&["runtime", "import", simruntime.to_str().unwrap()]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("licensed to you under the Xcode and Apple SDKs")
    );
    let done = run(&[
        "runtime",
        "import",
        simruntime.to_str().unwrap(),
        "--host-libs",
        libs.to_str().unwrap(),
        "--accept-apple-license",
        "--json",
    ]);
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let v = Json::parse(&String::from_utf8_lossy(&done.stdout)).unwrap();
    assert_eq!(v.str("id"), Some("ios-99.0-99a1"));
    assert_eq!(v.bool("ready"), Some(true), "{}", v.pretty());
    // One store for every imported Apple asset (runtimes and SDKs).
    let root = home.join("apple/runtimes/ios-99.0-99a1/root");
    assert!(home.join("apple/LICENSE-ACCEPTED").is_file());
    assert!(root.join("usr/lib/dyld_sim").is_file());
    assert!(
        root.join("System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64")
            .is_file()
    );
    assert!(
        std::fs::symlink_metadata(root.join("usr/lib/dyld_link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        !root.join("Applications").exists(),
        "built-in apps are skipped"
    );
    let ls = run(&["runtime", "ls", "--json"]);
    let v = Json::parse(&String::from_utf8_lossy(&ls.stdout)).unwrap();
    let ids: Vec<&str> = v.as_array().iter().filter_map(|r| r.str("id")).collect();
    assert_eq!(ids, ["sable-profile", "ios-99.0-99a1"]);
    let again = run(&[
        "runtime",
        "import",
        simruntime.to_str().unwrap(),
        "--accept-apple-license",
    ]);
    assert_eq!(
        again.status.code(),
        Some(1),
        "duplicate import is a conflict"
    );
    assert!(run(&["runtime", "rm", "ios-99.0-99a1"]).status.success());
    // Acceptance is recorded once and covers later imports. Without
    // --host-libs the runtime uses Sable's own host libraries.
    let later = run(&["runtime", "import", simruntime.to_str().unwrap(), "--json"]);
    assert!(
        later.status.success(),
        "{}",
        String::from_utf8_lossy(&later.stderr)
    );
    let v = Json::parse(&String::from_utf8_lossy(&later.stdout)).unwrap();
    assert_eq!(v.bool("ready"), Some(true), "{}", v.pretty());
    assert_eq!(v.str("libsystem"), Some("sable"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_runs_an_app_and_drives_it() {
    let d = start("cli");
    let app = firstframe(&d.home.join("bundles"));
    let sable = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("SABLE_HOME", &d.home)
            .env("SABLE_ADDR", &d.addr)
            .output()
            .unwrap()
    };
    let r = sable(&["run", app.to_str().unwrap(), "--json"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let shot = d.home.join("shot.png");
    let r = sable(&["tap", "20", "30"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let r = sable(&["screenshot", shot.to_str().unwrap()]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let (w, h, px) = png_pixels(&std::fs::read(&shot).unwrap());
    assert_eq!((w, h), (390, 844));
    assert_eq!(&px[..4], &[0, 0, 255, 255], "blue in RGBA after a left tap");
    let r = sable(&["swipe", "1", "2", "3", "4"]);
    assert_eq!(
        r.status.code(),
        Some(3),
        "not supported has its own exit status"
    );
    assert!(String::from_utf8_lossy(&r.stderr).contains("not_supported"));
    let r = sable(&["device", "ls", "--json"]);
    let v = Json::parse(&String::from_utf8_lossy(&r.stdout)).unwrap();
    assert_eq!(
        v.as_array()[0].get("app").unwrap().bool("running"),
        Some(true)
    );
    // Engine commands are untouched by the product CLI.
    let r = sable(&[
        "run",
        fixtures().join("bin/hello.macho").to_str().unwrap(),
        "interp",
    ]);
    assert_eq!(
        String::from_utf8_lossy(&r.stdout),
        "SABLE_ARM64_DARWIN_OK\n"
    );
}

#[test]
fn limits_refusals_and_hints() {
    let d = start("limits");
    // A JSON body over 1 MiB is refused, not buffered.
    let big = format!("{{\"name\":\"{}\"}}", "x".repeat(2 << 20));
    let r = http::request(
        &d.addr,
        "POST",
        "/v1/devices",
        "application/json",
        big.as_bytes(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(r.status, 413);
    // Chunked bodies and malformed request lines are refused.
    let mut s = std::net::TcpStream::connect(&d.addr).unwrap();
    s.write_all(b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")
        .unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 411"), "{reply}");
    let mut s = std::net::TcpStream::connect(&d.addr).unwrap();
    s.write_all(b"GET relative HTTP/1.1\r\n\r\n").unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
    // Errors say what to do next.
    let (s, e) = call(
        &d,
        "POST",
        "/v1/devices/nope/tap",
        Some(Json::obj().set("x", 1).set("y", 1)),
    );
    assert_eq!(s, 404);
    assert!(
        e.get("error")
            .unwrap()
            .str("hint")
            .unwrap()
            .contains("sable device ls")
    );
    // A large upload (over the in-memory limit) is spooled to disk and installs.
    let ff = firstframe(&d.home.join("bundles"));
    let noise: Vec<u8> = (0..3u32 << 20)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    let files: Vec<(String, Vec<u8>, u32)> = vec![
        (
            "FirstFrame.app/Info.plist".into(),
            std::fs::read(ff.join("Info.plist")).unwrap(),
            0o100644,
        ),
        (
            "FirstFrame.app/FirstFrame".into(),
            std::fs::read(ff.join("FirstFrame")).unwrap(),
            0o100755,
        ),
        ("FirstFrame.app/noise.bin".into(), noise, 0o100644),
    ];
    let entries: Vec<(&str, &[u8], u32, bool)> = files
        .iter()
        .map(|(n, b, m)| (n.as_str(), b.as_slice(), *m, false))
        .collect();
    let zip = sabled::fuzz::make_zip(&entries);
    assert!(zip.len() > 1 << 20);
    let dev = ok(
        &d,
        "POST",
        "/v1/devices",
        Some(Json::obj().set("name", "up")),
    )
    .str("id")
    .unwrap()
    .to_string();
    let r = http::request(
        &d.addr,
        "POST",
        &format!("/v1/devices/{dev}/apps"),
        "application/zip",
        &zip,
        None,
        None,
    )
    .unwrap();
    let status = r.status;
    let body = String::from_utf8_lossy(&r.body().unwrap()).into_owned();
    assert_eq!(status, 200, "{body}");
    assert!(
        std::fs::read_dir(d.home.join("spool"))
            .map(|e| e.count())
            .unwrap_or(0)
            == 0,
        "spooled upload removed"
    );
    // A zip that tries to escape is refused with the reason.
    let evil = sabled::fuzz::make_zip(&[("../../escape", b"x", 0o100644, false)]);
    let r = http::request(
        &d.addr,
        "POST",
        &format!("/v1/devices/{dev}/apps"),
        "application/zip",
        &evil,
        None,
        None,
    )
    .unwrap();
    assert_eq!(r.status, 400);
    assert!(String::from_utf8_lossy(&r.body().unwrap()).contains("escapes"));
}

#[test]
fn demo_and_bind_policy() {
    let home = scratch("bind");
    // Plain HTTP off loopback needs the loudly named flag, token or not.
    let r = Command::new(BIN)
        .args(["daemon", "--listen", "0.0.0.0:0", "--token", "generate"])
        .env("SABLE_HOME", &home)
        .env_remove("SABLE_TOKEN")
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(1));
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        err.contains("refusing to serve plain HTTP on 0.0.0.0:0")
            && err.contains("--insecure-plain-http")
            && err.contains("ssh -L"),
        "{err}"
    );
    let r = Command::new(BIN)
        .args(["daemon", "--listen", "0.0.0.0:0", "--insecure-plain-http"])
        .env("SABLE_HOME", &home)
        .env_remove("SABLE_TOKEN")
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&r.stderr)
            .contains("refusing to listen on 0.0.0.0:0 without a bearer token")
    );
    // The CLI has no TLS client: an https:// SABLE_ADDR is a usage error that
    // names the SSH tunnel, not a connection failure.
    let r = Command::new(BIN)
        .args(["device", "ls"])
        .env("SABLE_HOME", &home)
        .env("SABLE_ADDR", "https://sable.example:7480")
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(2));
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        err.contains("no TLS client") && err.contains("ssh -L 7480:127.0.0.1:7480"),
        "{err}"
    );
    let r = Command::new(BIN)
        .args([
            "daemon",
            "--listen",
            "0.0.0.0:0",
            "--insecure-plain-http",
            "--token",
            "short",
        ])
        .env("SABLE_HOME", &home)
        .env_remove("SABLE_TOKEN")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&r.stderr).contains("too short"));
    let _ = std::fs::remove_dir_all(&home);

    let d = start("demo");
    let r = Command::new(BIN)
        .args(["demo", "--json"])
        .env("SABLE_HOME", &d.home)
        .env("SABLE_ADDR", &d.addr)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let v = Json::parse(&String::from_utf8_lossy(&r.stdout)).unwrap();
    let dev = v.get("device").unwrap().str("id").unwrap().to_string();
    screen_is(&d, &dev, RED);
}

#[test]
fn cli_usage_errors_help_docs_and_refused_launch_logs() {
    let d = start("usage");
    let sable = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("SABLE_HOME", &d.home)
            .env("SABLE_ADDR", &d.addr)
            .output()
            .unwrap()
    };
    let r = sable(&["screenshoot"]);
    assert_eq!(r.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&r.stderr).contains("did you mean `sable screenshot`"));
    let r = sable(&["screenshot", "--foo"]);
    assert_eq!(r.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&r.stderr).contains("unknown option --foo"));
    let r = sable(&["tap", "--help"]);
    assert!(r.status.success());
    assert!(String::from_utf8_lossy(&r.stdout).contains("sable tap X Y"));
    let r = sable(&["--version"]);
    assert!(String::from_utf8_lossy(&r.stdout).starts_with("sable "));
    let r = sable(&["docs", "agents"]);
    assert!(String::from_utf8_lossy(&r.stdout).starts_with("# AGENTS.md"));

    // MCP: unknown tools are JSON-RPC errors; unknown arguments are refused.
    let rpc = |msg: &str| {
        let r = http::request(
            &d.addr,
            "POST",
            "/mcp",
            "application/json",
            msg.as_bytes(),
            None,
            None,
        )
        .unwrap();
        String::from_utf8_lossy(&r.body().unwrap()).into_owned()
    };
    assert!(rpc(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tapp","arguments":{}}}"#).contains("-32602"));
    let r = rpc(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tap","arguments":{"x":1,"y":1,"bogus":1}}}"#,
    );
    assert!(
        r.contains("unknown argument") && r.contains("\"isError\":true"),
        "{r}"
    );

    // A launch refused before the engine runs is still in the logs.
    let xml = br#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.example.Broken</string><key>CFBundleExecutable</key><string>FirstFrame</string></dict></plist>"#;
    let broken = make_app(
        &d.home.join("b"),
        "Broken",
        &fixtures().join("bin/hello.macho"),
        xml,
    );
    let r = sable(&["run", broken.to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(1));
    let err = String::from_utf8_lossy(&r.stderr);
    // The most basic problem comes first: this executable is not a UI app.
    assert!(
        err.contains("links neither UIKit nor SwiftUI") && err.contains("not an iOS UI app"),
        "{err}"
    );
    assert!(
        !err.contains("runtime import"),
        "no runtime detour for a non-UI binary: {err}"
    );
    let r = sable(&["logs"]);
    assert!(
        String::from_utf8_lossy(&r.stdout).contains("[sabled] launch dev.example.Broken refused")
    );
}

/// A stand-in NAME.simdevicetype (property lists only, no Apple bytes).
fn device_type(dir: &Path, name: &str, caps: &str, profile: &str) {
    let res = dir.join(format!("{name}.simdevicetype/Contents/Resources"));
    std::fs::create_dir_all(&res).unwrap();
    let plist = |body: &str| {
        format!(r#"<?xml version="1.0"?><plist version="1.0"><dict>{body}</dict></plist>"#)
    };
    std::fs::write(res.join("capabilities.plist"), plist(caps)).unwrap();
    std::fs::write(res.join("profile.plist"), plist(profile)).unwrap();
}

#[test]
fn device_types_frames_and_touches() {
    let d = start("frames");
    let dir = d.home.join("in");
    let types = dir.join("DeviceTypes");
    device_type(
        &types,
        "iPhone 99 Pro",
        "<key>capabilities</key><dict><key>main-screen-width</key><integer>1206</integer>\
         <key>main-screen-height</key><integer>2622</integer><key>main-screen-scale</key><integer>3</integer>\
         <key>DeviceCornerRadius</key><real>62</real><key>DeviceSupportsDynamicIsland</key><true/></dict>",
        "<key>minRuntimeVersion</key><string>99.0</string>",
    );
    device_type(
        &types,
        "iPhone 98",
        "<key>capabilities</key><dict><key>main-screen-width</key><integer>750</integer>\
         <key>main-screen-height</key><integer>1334</integer><key>main-screen-scale</key><integer>2</integer>\
         <key>HomeButtonType</key><integer>1</integer></dict>",
        "<key>maxRuntimeVersion</key><string>98.9</string>",
    );
    device_type(
        &types,
        "Apple Watch 99",
        "<key>main-screen-width</key><integer>400</integer>",
        "",
    );
    let sable = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("SABLE_HOME", &d.home)
            .env("SABLE_ADDR", &d.addr)
            .output()
            .unwrap()
    };
    let r = sable(&["devicetype", "import", types.to_str().unwrap(), "--json"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let v = Json::parse(&String::from_utf8_lossy(&r.stdout)).unwrap();
    assert_eq!(
        v.get("imported").unwrap().as_array().len(),
        2,
        "iPhones and iPads only"
    );

    let list = ok(&d, "GET", "/v1/devicetypes", None);
    let names: Vec<&str> = list
        .as_array()
        .iter()
        .filter_map(|t| t.str("name"))
        .collect();
    assert_eq!(names, ["iPhone 98", "iPhone 99 Pro"]);
    let pro = &list.as_array()[1];
    assert_eq!(
        (pro.num("width"), pro.num("height")),
        (Some(402.0), Some(874.0))
    );
    assert_eq!(pro.str("cutout"), Some("dynamic_island"));
    assert_eq!(list.as_array()[0].bool("home_button"), Some(true));

    let get = |path: &str| {
        let r = http::request(&d.addr, "GET", path, "", &[], None, None).unwrap();
        let headers = r.headers.clone();
        (r.status, headers, r.body().unwrap())
    };
    let (status, _, svg) = get("/v1/devicetypes/iPhone%2099%20Pro/frame.svg");
    assert_eq!(status, 200);
    let svg = String::from_utf8(svg).unwrap();
    assert!(
        svg.starts_with("<svg") && svg.contains("original Sable drawing"),
        "{svg}"
    );
    let png = d.home.join("frame.png");
    let r = sable(&[
        "frame",
        "--type",
        "iPhone 98",
        "--output",
        png.to_str().unwrap(),
        "--scale",
        "1",
    ]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let (w, h, _) = png_pixels(&std::fs::read(&png).unwrap());
    assert!(
        w > 375 && h > 667,
        "the frame surrounds the 375x667 screen: {w}x{h}"
    );

    // A real runtime (stand-in) picks its device types by name and checks
    // which iOS versions each one runs.
    let rt = dir.join("iOS 99.0.simruntime/Contents/Resources/RuntimeRoot");
    std::fs::create_dir_all(rt.join("usr/lib")).unwrap();
    std::fs::create_dir_all(rt.join("System/Library/CoreServices")).unwrap();
    std::fs::write(rt.join("usr/lib/dyld_sim"), b"stand-in").unwrap();
    std::fs::write(
        rt.join("System/Library/CoreServices/SystemVersion.plist"),
        br#"<?xml version="1.0"?><plist version="1.0"><dict><key>ProductVersion</key><string>99.0</string><key>ProductBuildVersion</key><string>99A1</string></dict></plist>"#,
    )
    .unwrap();
    let libs = dir.join("hostlib");
    std::fs::create_dir_all(&libs).unwrap();
    for l in sabled::runtime::HOST_LIBS {
        std::fs::write(libs.join(l), b"stand-in").unwrap();
    }
    std::fs::write(dir.join("agent.dylib"), b"stand-in").unwrap();
    let r = sable(&[
        "runtime",
        "import",
        dir.join("iOS 99.0.simruntime").to_str().unwrap(),
        "--host-libs",
        libs.to_str().unwrap(),
        "--agent",
        dir.join("agent.dylib").to_str().unwrap(),
        "--device-type",
        types.join("iPhone 99 Pro.simdevicetype").to_str().unwrap(),
        "--accept-apple-license",
    ]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let (status, v) = call(
        &d,
        "POST",
        "/v1/devices",
        Some(
            Json::obj()
                .set("name", "old")
                .set("runtime", "iOS 99.0")
                .set("type", "iPhone 98"),
        ),
    );
    assert_eq!(status, 400, "{}", v.pretty());
    let err = v.get("error").unwrap();
    assert!(
        err.str("message")
            .unwrap()
            .contains("does not run iOS 99.0"),
        "{}",
        v.pretty()
    );
    assert!(
        err.str("hint").unwrap().contains("iPhone 99 Pro"),
        "{}",
        v.pretty()
    );
    let r = sable(&[
        "device",
        "create",
        "new",
        "--type",
        "iphone 99 pro",
        "--runtime",
        "iOS 99.0",
        "--json",
    ]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let v = Json::parse(&String::from_utf8_lossy(&r.stdout)).unwrap();
    assert_eq!(
        v.get("device").unwrap().str("name"),
        Some("iPhone 99 Pro"),
        "{}",
        v.pretty()
    );
    assert_eq!(
        v.get("screen").unwrap().num("width"),
        Some(402.0),
        "{}",
        v.pretty()
    );
    let layout = ok(&d, "GET", "/v1/devices/new/frame", None);
    assert_eq!(layout.get("screen").unwrap().num("width"), Some(402.0));
    assert!(layout.num("width").unwrap() > 402.0);
    let (status, v) = call(
        &d,
        "POST",
        "/v1/devices",
        Some(Json::obj().set("name", "p").set("type", "iPhone 99 Pro")),
    );
    assert_eq!(
        status,
        400,
        "the profile runtime has one screen: {}",
        v.pretty()
    );
    ok(&d, "DELETE", "/v1/devices/new", None);

    // MCP lists every device type.
    let r = http::request(
        &d.addr,
        "POST",
        "/mcp",
        "application/json",
        Json::obj()
            .set("jsonrpc", "2.0")
            .set("id", 1)
            .set("method", "tools/call")
            .set(
                "params",
                Json::obj()
                    .set("name", "list_devices")
                    .set("arguments", Json::obj()),
            )
            .to_string()
            .as_bytes(),
        None,
        None,
    )
    .unwrap();
    let text = String::from_utf8_lossy(&r.body().unwrap()).into_owned();
    assert!(
        text.contains("iPhone 99 Pro") && text.contains("device_types"),
        "{text}"
    );

    // The profile phone in its frame: the screen sits inside the drawing,
    // and a tap leaves a touch circle when touches are asked for.
    let app = firstframe(&d.home.join("bundles"));
    let run = ok(
        &d,
        "POST",
        "/v1/run",
        Some(Json::obj().set("path", app.to_str().unwrap())),
    );
    let dev = run.get("device").unwrap().str("id").unwrap().to_string();
    let layout = ok(&d, "GET", &format!("/v1/devices/{dev}/frame"), None);
    let (lw, lh) = (layout.num("width").unwrap(), layout.num("height").unwrap());
    let screen = layout.get("screen").unwrap();
    let (sx, sy) = (screen.num("x").unwrap(), screen.num("y").unwrap());
    assert_eq!(
        (screen.num("width"), screen.num("height")),
        (Some(390.0), Some(844.0))
    );
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(Json::obj().set("x", 100).set("y", 400)),
    );
    screen_is(&d, &dev, BLUE);
    let pixel = |png: &[u8], x: f64, y: f64| {
        let (w, _, px) = png_pixels(png);
        let at = (y as usize * w as usize + x as usize) * 4;
        px[at..at + 4].to_vec()
    };
    let (status, headers, framed) =
        get(&format!("/v1/devices/{dev}/screenshot?format=png&frame=1"));
    assert_eq!(status, 200);
    let (w, h, _) = png_pixels(&framed);
    assert_eq!((w as f64, h as f64), (lw.ceil(), lh.ceil()));
    assert_eq!(
        headers.get("x-sable-screen-rect").map(String::as_str),
        Some(format!("{sx} {sy} 390 844").as_str())
    );
    assert_eq!(
        pixel(&framed, sx + 200.0, sy + 200.0),
        [0, 0, 255, 255],
        "blue screen inside the frame"
    );
    assert_ne!(
        pixel(&framed, 2.0, sy + 400.0),
        [0, 0, 255, 255],
        "frame outside the screen"
    );
    let (_, _, touched) = get(&format!(
        "/v1/devices/{dev}/screenshot?format=png&frame=1&touches=1"
    ));
    let p = pixel(&touched, sx + 100.0, sy + 400.0);
    assert!(
        p[0] > 60 && p[1] > 60,
        "a light touch circle over blue: {p:?}"
    );
    let (_, _, plain) = get(&format!(
        "/v1/devices/{dev}/screenshot?format=png&touches=1"
    ));
    let (w, h, _) = png_pixels(&plain);
    assert_eq!(
        (w, h),
        (390, 844),
        "touches without the frame keep the screen size"
    );
    assert!(pixel(&plain, 100.0, 400.0)[0] > 60);
    let (_, _, scaled) = get(&format!(
        "/v1/devices/{dev}/screenshot?format=png&frame=1&scale=2"
    ));
    let (w, _, _) = png_pixels(&scaled);
    assert_eq!(w as f64, (lw * 2.0).ceil());
    let (status, _) = call(
        &d,
        "GET",
        &format!("/v1/devices/{dev}/screenshot?scale=9"),
        None,
    );
    assert_eq!(status, 400, "scale is bounded");
    // Actions save framed screenshots and say where the screen is in them.
    let shot = d.home.join("act.png");
    let r = sable(&[
        "tap",
        "300",
        "400",
        "--output",
        shot.to_str().unwrap(),
        "--frame",
        "--touches",
    ]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let text = String::from_utf8_lossy(&r.stdout);
    assert!(
        text.contains("new frame(s)") && text.contains("screen is at"),
        "{text}"
    );
    let (w, _, _) = png_pixels(&std::fs::read(&shot).unwrap());
    assert_eq!(w as f64, lw.ceil(), "framed");
    let help = sable(&["help", "key"]);
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("return, "),
        "key names in help"
    );
    let help = sable(&["runtime", "import", "--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains("RuntimeRoot"));

    // Tile stream: the first message is the whole image, then only changes;
    // an idle phone sends nothing.
    let mut ws = std::net::TcpStream::connect(&d.addr).unwrap();
    ws.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(ws, "GET /v1/devices/{dev}/ws?tiles=1&frame=1&scale=0.5 HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        ws.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    let read_msg = |ws: &mut std::net::TcpStream| -> std::io::Result<Vec<u8>> {
        let mut h = [0u8; 2];
        ws.read_exact(&mut h)?;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut l = [0u8; 2];
            ws.read_exact(&mut l)?;
            len = u16::from_be_bytes(l) as u64;
        } else if len == 127 {
            let mut l = [0u8; 8];
            ws.read_exact(&mut l)?;
            len = u64::from_be_bytes(l);
        }
        let mut p = vec![0u8; len as usize];
        ws.read_exact(&mut p)?;
        Ok(p)
    };
    let rects = |m: &[u8]| -> Vec<[u16; 4]> {
        assert_eq!(&m[..4], b"SBT1");
        let n = u16::from_le_bytes([m[12], m[13]]) as usize;
        let mut at = 14 + n * 12;
        (0..n)
            .map(|i| {
                let e = &m[14 + i * 12..26 + i * 12];
                let v = |k: usize| u16::from_le_bytes([e[k], e[k + 1]]);
                let len = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
                assert_eq!(&m[at..at + 2], &[0xff, 0xd8], "JPEG");
                at += len;
                [v(0), v(2), v(4), v(6)]
            })
            .collect()
    };
    let first = read_msg(&mut ws).unwrap();
    let (iw, ih) = (
        u16::from_le_bytes([first[4], first[5]]),
        u16::from_le_bytes([first[6], first[7]]),
    );
    assert_eq!(
        (iw as f64, ih as f64),
        ((lw * 0.5).round(), (lh * 0.5).round())
    );
    assert_eq!(rects(&first), vec![[0, 0, iw, ih]], "whole image first");
    ws.set_read_timeout(Some(Duration::from_millis(1500)))
        .unwrap();
    assert!(read_msg(&mut ws).is_err(), "idle: nothing sent");
    ws.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(Json::obj().set("x", 100).set("y", 400)),
    );
    let next = rects(&read_msg(&mut ws).unwrap());
    assert!(!next.is_empty());
    for r in &next {
        assert!(r[0] + r[2] <= iw && r[1] + r[3] <= ih);
    }
}

#[test]
fn build_jobs_report_failures_with_a_log() {
    let d = start("builds");
    let (status, v) = call(
        &d,
        "POST",
        "/v1/builds",
        Some(Json::obj().set("path", "/no/such/project")),
    );
    assert_eq!(status, 400, "{}", v.pretty());
    assert!(v.get("error").unwrap().str("hint").is_some());
    let empty = d.home.join("empty-project");
    std::fs::create_dir_all(&empty).unwrap();
    let job = ok(
        &d,
        "POST",
        "/v1/builds",
        Some(
            Json::obj()
                .set("path", empty.to_str().unwrap())
                .set("run", false),
        ),
    );
    let id = job.str("id").unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(60);
    let done = loop {
        let v = ok(&d, "GET", &format!("/v1/builds/{id}"), None);
        if matches!(v.str("state"), Some("done" | "failed")) {
            break v;
        }
        assert!(Instant::now() < deadline, "build job did not finish");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(done.str("state"), Some("failed"), "{}", done.pretty());
    let err = done.get("error").unwrap().get("error").unwrap();
    assert!(
        err.str("message").is_some() && err.str("hint").is_some(),
        "{}",
        done.pretty()
    );
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/builds/{id}/log?follow=1"),
        "",
        &[],
        None,
        None,
    )
    .unwrap();
    let log = String::from_utf8_lossy(&r.body().unwrap()).into_owned();
    assert!(
        log.starts_with("$ sable build") && log.contains("build failed"),
        "{log}"
    );
    let all = ok(&d, "GET", "/v1/builds", None);
    assert_eq!(all.as_array().len(), 1);
}

/// One raw request with extra header lines; returns status, headers, body.
fn raw(addr: &str, method: &str, path: &str, extra: &[&str]) -> (u16, String, String) {
    let mut c = std::net::TcpStream::connect(addr).unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 0\r\n"
    );
    for h in extra {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    c.write_all(head.as_bytes()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    let (h, b) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = h.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, h.to_string(), b.to_string())
}

#[test]
fn token_rides_in_headers_and_cookies_never_urls() {
    let token = "dx-token-0123456789abcdef";
    let d = start_with("auth", Some(token));
    let a = d.addr.as_str();
    let bearer = format!("Authorization: Bearer {token}");
    let cookie = format!("Cookie: other=1; sable_token={token}");
    assert_eq!(raw(a, "GET", "/v1/devices", &[]).0, 401);
    assert_eq!(
        raw(
            a,
            "GET",
            "/v1/devices",
            &["Authorization: Bearer wrong-token-0123456789"]
        )
        .0,
        401
    );
    assert_eq!(raw(a, "GET", "/v1/devices", &[&bearer]).0, 200);
    // The URL is no place for a token: refused, with a hint saying where it goes.
    let (status, _, body) = raw(a, "GET", &format!("/v1/devices?token={token}"), &[]);
    assert_eq!(status, 401);
    assert!(body.contains("#token="), "{body}");
    // The pages and the health check need no token; they hold no data.
    for page in ["/", "/dashboard", "/v1/health"] {
        assert_eq!(raw(a, "GET", page, &[]).0, 200, "{page}");
    }
    // A browser trades the token for an HttpOnly, Secure, SameSite=Strict cookie.
    assert_eq!(raw(a, "POST", "/v1/session", &[]).0, 401);
    let (status, head, _) = raw(a, "POST", "/v1/session", &[&bearer]);
    assert_eq!(status, 200);
    let set = head
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
        .unwrap();
    for part in [
        &format!("sable_token={token}"),
        "HttpOnly",
        "Secure",
        "SameSite=Strict",
        "Path=/",
    ] {
        assert!(set.contains(part), "{set}");
    }
    assert_eq!(raw(a, "GET", "/v1/session", &[&cookie]).0, 200);
    assert_eq!(raw(a, "GET", "/v1/devices", &[&cookie]).0, 200);
    assert_eq!(
        raw(
            a,
            "GET",
            "/v1/devices",
            &["Cookie: sable_token=wrong-token-012345"]
        )
        .0,
        401
    );
    // The cookie counts only from the daemon's own pages.
    let own = format!("Origin: http://{a}");
    assert_eq!(raw(a, "GET", "/v1/devices", &[&cookie, &own]).0, 200);
    assert_eq!(
        raw(
            a,
            "GET",
            "/v1/devices",
            &[&cookie, "Origin: https://evil.example"]
        )
        .0,
        401
    );
    let (_, head, _) = raw(a, "DELETE", "/v1/session", &[&bearer]);
    assert!(head.contains("Max-Age=0"), "{head}");
    // A request a proxy forwarded is remote: it may not name paths on this host.
    let (status, _, body) = raw(
        a,
        "POST",
        "/v1/builds",
        &[&bearer, "X-Forwarded-For: 203.0.113.7"],
    );
    assert!(
        status == 403 && body.contains("forbidden"),
        "{status} {body}"
    );
    drop(d);
    // A tokenless daemon serves only its own host, not a proxy's clients.
    let d = start("auth-open");
    assert_eq!(raw(&d.addr, "GET", "/v1/devices", &[]).0, 200);
    let (status, _, body) = raw(
        &d.addr,
        "GET",
        "/v1/devices",
        &["X-Forwarded-For: 203.0.113.7"],
    );
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("--token generate"), "{body}");
    assert_eq!(
        raw(
            &d.addr,
            "GET",
            "/v1/health",
            &["X-Forwarded-For: 203.0.113.7"]
        )
        .0,
        200
    );
}
