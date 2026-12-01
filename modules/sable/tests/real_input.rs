//! Real iOS runtime through sabled, end to end: Apple's runtime imported by
//! reference with Sable's agent, SandboxDemo and InputLab launched with
//! `sable run`, screenshots, taps, streaming, typing, swipes, long press,
//! pinch and buttons, checked against the app's own frames and logs.
//!
//! Needs Linux arm64 and files that never enter the repository (as
//! tests/real_runtime.rs): SABLE_SIM_ROOT (RuntimeRoot),
//! SABLE_SIM_AGENT (scripts/build-sim-agent.sh), SABLE_SIM_DEVICE_TYPE
//! (an iPhone .simdevicetype) and SABLE_SIM_APPS (scripts/build-sim-apps.sh
//! output: SandboxDemo.app, InputLab.app). Skipped without them, unless
//! SABLE_REQUIRE_SIM=1. Optional: SABLE_SIM_HOST_LIBS (the Mac's libsystem
//! instead of Sable's own) and SABLE_SIM_DYLD_CACHE (the dyld shared cache
//! CoreSimulator built on the Mac, for runtimes that ship none: iOS 26).
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]
use sabled::http;
use sabled::json::Json;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_sable");

struct Env {
    root: String,
    /// Apple's host libraries, or None for Sable's own libsystem.
    host_libs: Option<String>,
    dyld_cache: Option<String>,
    agent: String,
    device_type: String,
    apps: PathBuf,
}

fn env() -> Option<Env> {
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let e = (|| {
        Some(Env {
            root: get("SABLE_SIM_ROOT")?,
            host_libs: get("SABLE_SIM_HOST_LIBS"),
            dyld_cache: get("SABLE_SIM_DYLD_CACHE"),
            agent: get("SABLE_SIM_AGENT")?,
            // sabled imports NAME.simdevicetype or a directory of them
            device_type: get("SABLE_SIM_DEVICE_TYPES").or_else(|| get("SABLE_SIM_DEVICE_TYPE"))?,
            apps: get("SABLE_SIM_APPS")?.into(),
        })
    })();
    if e.is_none() {
        assert!(
            std::env::var("SABLE_REQUIRE_SIM").as_deref() != Ok("1"),
            "SABLE_REQUIRE_SIM=1 but SABLE_SIM_ROOT/AGENT/DEVICE_TYPE/APPS are not all set"
        );
        eprintln!("real runtime not available: skipped");
    }
    e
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
            Some(Duration::from_secs(10)),
        );
        std::thread::sleep(Duration::from_millis(500));
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn start() -> Daemon {
    let home = std::env::temp_dir().join(format!("sable-real-input-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let child = Command::new(BIN)
        .args(["daemon", "--listen", "127.0.0.1:0"])
        .env("SABLE_HOME", &home)
        .env("SABLE_QUIET", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut d = Daemon {
        child,
        addr: String::new(),
        home,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while d.addr.is_empty() {
        if let Ok(t) = std::fs::read_to_string(d.home.join("sabled.json"))
            && let Ok(v) = Json::parse(&t)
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
        Some(Duration::from_secs(300)),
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
    let (s, v) = call(d, method, path, body);
    if s >= 300 {
        // a device call that failed: the app's log says why
        let log = path
            .strip_prefix("/v1/devices/")
            .and_then(|p| p.split('/').next())
            .map(|dev| logs(d, dev))
            .unwrap_or_default();
        panic!("{method} {path}: {s} {}\n{log}", v.pretty());
    }
    v
}

/// The device's screen in points (it depends on the device type).
fn screen_size(d: &Daemon, dev: &str) -> (i64, i64) {
    let v = ok(d, "GET", &format!("/v1/devices/{dev}"), None);
    let s = v.get("screen").unwrap();
    (
        s.num("width").unwrap() as i64,
        s.num("height").unwrap() as i64,
    )
}

fn raw_screen(d: &Daemon, dev: &str) -> Vec<u8> {
    let (w, h) = screen_size(d, dev);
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
        Some(w.to_string().as_str())
    );
    assert_eq!(
        r.headers.get("x-sable-height").map(String::as_str),
        Some(h.to_string().as_str())
    );
    r.body().unwrap()
}

fn logs(d: &Daemon, dev: &str) -> String {
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/devices/{dev}/logs?tail=400"),
        "",
        &[],
        None,
        None,
    )
    .unwrap();
    String::from_utf8_lossy(&r.body().unwrap()).into_owned()
}

/// Wait until the app's log has `needle` (input is delivered asynchronously).
fn wait_log(d: &Daemon, dev: &str, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !logs(d, dev).contains(needle) {
        assert!(
            Instant::now() < deadline,
            "no {needle:?} in the app log:\n{}",
            logs(d, dev)
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn real_runtime_apps_render_and_take_input_through_sabled() {
    let Some(e) = env() else { return };
    let d = start();
    let rt = ok(
        &d,
        "POST",
        "/v1/runtimes/import",
        Some(
            {
                let o = Json::obj()
                    .set("path", e.root.as_str())
                    .set("reference", true);
                let o = match &e.host_libs {
                    Some(h) => o.set("host_libs", h.as_str()),
                    None => o,
                };
                match &e.dyld_cache {
                    Some(c) => o.set("dyld_cache", c.as_str()),
                    None => o,
                }
            }
            .set("agent", e.agent.as_str())
            .set("device_type", e.device_type.as_str())
            .set("accept_apple_license", true),
        ),
    );
    assert_eq!(rt.bool("ready"), Some(true), "{}", rt.pretty());
    let rid = rt.str("id").unwrap().to_string();
    let dev = ok(
        &d,
        "POST",
        "/v1/devices",
        Some(Json::obj().set("name", "ios").set("runtime", rid.as_str())),
    )
    .str("id")
    .unwrap()
    .to_string();
    let caps = ok(&d, "GET", &format!("/v1/devices/{dev}"), None)
        .get("capabilities")
        .unwrap()
        .clone();
    for op in [
        "screenshot",
        "stream",
        "tap",
        "long_press",
        "swipe",
        "pinch",
        "type_text",
        "press_key",
        "set_keyboard_mode",
        "press_button",
    ] {
        assert_eq!(
            caps.get(op).unwrap().bool("supported"),
            Some(true),
            "{op}: {}",
            caps.pretty()
        );
    }

    // SandboxDemo: first frame, a tap on "+", the counter changes on screen.
    let run = ok(
        &d,
        "POST",
        "/v1/run",
        Some(
            Json::obj()
                .set("path", e.apps.join("SandboxDemo.app").display().to_string())
                .set("device", dev.as_str()),
        ),
    );
    assert!(
        run.get("launch").unwrap().num("frames").unwrap() >= 1.0,
        "{}",
        run.pretty()
    );
    let (sw, sh) = screen_size(&d, &dev);
    let before = raw_screen(&d, &dev);
    let tap = ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        // SandboxDemo's "+": 50 pt right of the middle, 449/874 of the way down
        Some(Json::obj().set("x", sw / 2 + 50).set("y", sh * 449 / 874)),
    );
    assert!(
        tap.num("frames_presented").unwrap() >= 1.0,
        "{}",
        tap.pretty()
    );
    let after = raw_screen(&d, &dev);
    assert_ne!(before, after, "the tap on + changed nothing on screen");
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
    assert!(
        r.body()
            .unwrap()
            .starts_with(b"--sableframe\r\nContent-Type: image/jpeg")
    );

    // InputLab: typing, return, a drag, long press, pinch, buttons.
    ok(
        &d,
        "POST",
        "/v1/run",
        Some(
            Json::obj()
                .set("path", e.apps.join("InputLab.app").display().to_string())
                .set("device", dev.as_str()),
        ),
    );
    // InputLab lays out from the safe area and the width, and logs where to touch
    wait_log(&d, &dev, "lab: layout field");
    let at: Vec<i64> = logs(&d, &dev)
        .lines()
        .find_map(|l| {
            l.split_once("lab: layout field ")
                .map(|(_, r)| r.to_string())
        })
        .unwrap()
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    let (field, card) = ((at[0], at[1]), (at[2], at[3]));
    // On the Duo the software keyboard covers the card after the field gains focus.
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/swipe"),
        Some(
            Json::obj()
                .set("start_x", card.0)
                .set("start_y", card.1)
                .set("end_x", card.0 + 80)
                .set("end_y", card.1)
                .set("duration_ms", 500),
        ),
    );
    wait_log(&d, &dev, "lab: pan ended");
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/long_press"),
        Some(
            Json::obj()
                .set("x", card.0 + 70)
                .set("y", card.1)
                .set("duration_ms", 900),
        ),
    );
    wait_log(&d, &dev, "lab: long press");
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/pinch"),
        Some(
            Json::obj()
                .set("x", card.0 + 70)
                .set("y", card.1)
                .set("scale", 1.6),
        ),
    );
    wait_log(&d, &dev, "lab: pinch ended");
    let blank = raw_screen(&d, &dev);
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(Json::obj().set("x", field.0).set("y", field.1)),
    );
    wait_log(&d, &dev, "lab: editing began");
    // InputLab's lower quarter is static until UIKit presents the keyboard.
    let lower_quarter = blank.len() * 3 / 4;
    let deadline = Instant::now() + Duration::from_secs(20);
    while raw_screen(&d, &dev)[lower_quarter..] == blank[lower_quarter..] {
        assert!(
            Instant::now() < deadline,
            "the software keyboard did not appear in the frame"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/type"),
        Some(Json::obj().set("text", "Hi Sable!")),
    );
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/key"),
        Some(Json::obj().set("key", "return")),
    );
    wait_log(&d, &dev, "lab: return Hi Sable!");
    assert_ne!(raw_screen(&d, &dev), blank, "typed text is not on screen");
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/button"),
        Some(Json::obj().set("button", "home")),
    );
    wait_log(&d, &dev, "lab: scene background");
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/button"),
        Some(Json::obj().set("button", "lock")),
    );
    wait_log(&d, &dev, "lab: scene foreground");

    // Not faked: volume is refused with the reason.
    let (s, v) = call(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/button"),
        Some(Json::obj().set("button", "volume_up")),
    );
    assert_eq!(s, 501, "volume_up: {}", v.pretty());

    // Relaunch the same app on the same phone. The default fork server must
    // use the new hardware attachment state when the field becomes active.
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/keyboard"),
        Some(Json::obj().set("mode", "hardware")),
    );
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/apps/dev.sable.InputLab/launch"),
        None,
    );
    wait_log(&d, &dev, "lab: layout field");
    let before_focus = raw_screen(&d, &dev);
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/tap"),
        Some(Json::obj().set("x", field.0).set("y", field.1)),
    );
    wait_log(&d, &dev, "lab: editing began");
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/type"),
        Some(Json::obj().set("text", "hi")),
    );
    wait_log(&d, &dev, "lab: text hi");
    assert!(
        raw_screen(&d, &dev)[lower_quarter..] == before_focus[lower_quarter..],
        "hardware mode presented a software keyboard"
    );
}

/// A screenshot's size in points and its bytes (raw BGRA, or a PNG with `framed`).
fn shot(d: &Daemon, dev: &str, query: &str) -> (i64, i64, Vec<u8>) {
    let r = http::request(
        &d.addr,
        "GET",
        &format!("/v1/devices/{dev}/screenshot?{query}"),
        "",
        &[],
        None,
        None,
    )
    .unwrap();
    assert_eq!(r.status, 200);
    let num = |k: &str| {
        r.headers
            .get(k)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(-1)
    };
    let (w, h) = (num("x-sable-width"), num("x-sable-height"));
    (w, h, r.body().unwrap())
}

/// The width and height of a PNG.
fn png_size(png: &[u8]) -> (u32, u32) {
    let be = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (be(16), be(20))
}

#[test]
fn real_runtime_rotates_end_to_end() {
    let Some(e) = env() else { return };
    let d = start();
    let mut import = Json::obj()
        .set("path", e.root.as_str())
        .set("reference", true);
    if let Some(h) = &e.host_libs {
        import = import.set("host_libs", h.as_str());
    }
    if let Some(c) = &e.dyld_cache {
        import = import.set("dyld_cache", c.as_str());
    }
    let import = import
        .set("agent", e.agent.as_str())
        .set("device_type", e.device_type.as_str())
        .set("accept_apple_license", true);
    let rt = ok(&d, "POST", "/v1/runtimes/import", Some(import));
    let rid = rt.str("id").unwrap().to_string();
    let dev = ok(
        &d,
        "POST",
        "/v1/devices",
        Some(Json::obj().set("name", "turn").set("runtime", rid.as_str())),
    )
    .str("id")
    .unwrap()
    .to_string();
    let caps = ok(&d, "GET", &format!("/v1/devices/{dev}"), None);
    let rotate = caps.get("capabilities").unwrap().get("rotate").unwrap();
    assert_eq!(rotate.bool("supported"), Some(true), "{}", rotate.pretty());
    ok(
        &d,
        "POST",
        "/v1/run",
        Some(
            Json::obj()
                .set("path", e.apps.join("SandboxDemo.app").display().to_string())
                .set("device", dev.as_str()),
        ),
    );
    let (pw, ph) = screen_size(&d, &dev);
    assert!(pw < ph, "a phone starts in portrait: {pw}x{ph}");
    // the status bar (UIKit's, drawn by the agent as SpringBoard would): the
    // clock, left of the island or notch, is dark text on SandboxDemo's white
    let (w, _, raw) = shot(&d, &dev, "format=raw");
    let dark = |raw: &[u8], w: i64, (x0, y0, x1, y1): (i64, i64, i64, i64)| {
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                raw[i] < 100 && raw[i + 1] < 100 && raw[i + 2] < 100
            })
            .count()
    };
    let clock = (pw / 20, 4, pw * 9 / 20, 44);
    let ink = dark(&raw, w, clock);
    assert!(
        ink > 30,
        "no status bar clock in portrait ({ink} dark pixels)"
    );
    for side in ["landscape_left", "landscape_right"] {
        ok(
            &d,
            "POST",
            &format!("/v1/devices/{dev}/rotate"),
            Some(Json::obj().set("orientation", side)),
        );
        // the frame turns with the app: wider than tall, the same points
        let (w, h, before) = shot(&d, &dev, "format=raw");
        assert_eq!((w, h), (ph, pw), "{side}: the screenshot is {w}x{h}");
        // phones hide the status bar in landscape, as UIKit does
        assert_eq!(
            dark(&before, w, (0, 0, w, 20)),
            0,
            "{side}: a status bar in landscape"
        );
        // SandboxDemo centers its two blue counter buttons horizontally. The
        // tab bar changes their vertical position between iPhone and iPad.
        let button_x = w / 2 + 50;
        let button_rows: Vec<_> = (h / 4..3 * h / 4)
            .filter(|&y| {
                let i = ((y * w + button_x) * 4) as usize;
                before[i] > 180 && before[i + 2] < 80 // blue in BGRA
            })
            .collect();
        let button_y = *button_rows
            .get(button_rows.len() / 2)
            .expect("SandboxDemo's blue increment button is visible in landscape");
        let tap = ok(
            &d,
            "POST",
            &format!("/v1/devices/{dev}/tap"),
            Some(Json::obj().set("x", button_x).set("y", button_y)),
        );
        assert!(
            tap.num("frames_presented").unwrap() >= 1.0,
            "{}",
            tap.pretty()
        );
        let (_, _, after) = shot(&d, &dev, "format=raw");
        assert_ne!(
            before, after,
            "{side}: the tap on + changed nothing on screen"
        );
        // with the device drawn around it, the picture is turned too
        let (_, _, png) = shot(&d, &dev, "format=png&frame=1");
        let (fw, fh) = png_size(&png);
        assert!(fw > fh, "{side}: the framed screenshot is {fw}x{fh}");
        // points of the portrait screen below the turned one are off screen
        let (s, v) = call(
            &d,
            "POST",
            &format!("/v1/devices/{dev}/tap"),
            Some(Json::obj().set("x", 10).set("y", ph - 10)),
        );
        assert_eq!(
            s,
            400,
            "{side}: a tap below the turned screen: {}",
            v.pretty()
        );
    }
    ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/rotate"),
        Some(Json::obj().set("orientation", "portrait")),
    );
    let (w, h, _) = shot(&d, &dev, "format=raw");
    assert_eq!((w, h), (pw, ph), "back in portrait: {w}x{h}");

    // the clock is 9:41 by default; a phone's status bar can be set, as with
    // `simctl status_bar override`, from its app's next launch
    let set = ok(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/status_bar"),
        Some(Json::obj().set("time", "12:08")),
    );
    assert_eq!(
        set.get("status_bar").and_then(|s| s.str("time")),
        Some("12:08"),
        "{}",
        set.pretty()
    );
    let (s, _) = call(
        &d,
        "POST",
        &format!("/v1/devices/{dev}/status_bar"),
        Some(Json::obj().set("battery", 150.0)),
    );
    assert_eq!(s, 400, "a battery level over 100 is refused");
    ok(
        &d,
        "POST",
        "/v1/run",
        Some(
            Json::obj()
                .set("path", e.apps.join("SandboxDemo.app").display().to_string())
                .set("device", dev.as_str()),
        ),
    );
    let (w2, _, again) = shot(&d, &dev, "format=raw");
    let pick = |raw: &[u8], w: i64| -> Vec<u8> {
        let (x0, y0, x1, y1) = clock;
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                raw[i..i + 3].to_vec()
            })
            .collect()
    };
    assert!(dark(&again, w2, clock) > 30, "no clock after the override");
    assert_ne!(
        pick(&raw, w),
        pick(&again, w2),
        "the clock did not change to 12:08"
    );
}
