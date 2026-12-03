//! The `sable` command line for devices and apps. It talks to `sabled` over
//! HTTP and starts it in the background when it is not running.
use crate::codec;
use crate::error::ApiError;
use crate::http;
use crate::json::Json;
use crate::runtime;
use crate::store::{self, Paths};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const USAGE: &str = "\
sable: run iOS simulator apps on this host and drive them. With Apple's iOS
runtime imported from your Xcode (Linux arm64), unmodified UIKit and SwiftUI
apps render and take taps, swipes, typing and buttons: `sable docs real-apps`.
Without it, apps written against Sable's own UIKit subset run anywhere
(`sable demo`). What works where: `sable docs support-matrix`.

Quick start:
  sable demo                          run the bundled example app (FirstFrame)
  sable run MyApp.app                 create/boot a device, install, launch (.app, .zip, .ipa)
                                      [--type 'iPhone 17 Pro'] [--runtime 'iOS 27.2']
  sable screenshot shot.png           the screen, in points
  sable tap 100 400                   touch at (x, y) in points
  sable logs -f                       the app's output

Devices and apps:
  sable device keyboard NAME software|hardware
  sable device ls | create [NAME] [--type 'iPhone 17 Pro'] [--runtime 'iOS 27.2'] [--scale 1|3] | boot D | shutdown D | rm D
  sable devicetype ls | import DIR             device types from your Xcode data (screen, frame art)
  sable app install PATH | ls | launch BUNDLE_ID | terminate [BUNDLE_ID] | uninstall BUNDLE_ID
  sable tap X Y [--output shot.png] | long-press X Y [MS] | swipe X1 Y1 X2 Y2 [--duration MS]
  sable pinch X Y SCALE [--duration MS] | type TEXT | key KEY | button home|lock | rotate ORIENTATION | open-url URL
  sable screenshot [FILE|-] [--format png|jpeg|raw] [--frame] [--touches] [--scale K]
  sable frame [--type NAME] [--output FILE.svg|FILE.png]   the original device-frame drawing
  sable stream [--output FILE|-] [--frames N] [--frame] [--touches]   MJPEG; without --output, prints the URLs
  sable logs [-f] [--tail N] [--all]          since the latest launch (--all: every launch)

Runtimes (Apple's runtime is never shipped by Sable; you import your own):
  sable runtime ls
  sable runtime import PATH [--reference] [--host-libs DIR] [--dyld-cache DIR] [--agent DYLIB] [--device-type DIR] [--with-apps] --accept-apple-license
  sable runtime rm ID

Daemon and agents:
  sable daemon [--listen ADDR] [--token T]    run sabled in the foreground (same as `sabled`); plain HTTP,
                                              so off loopback it needs --insecure-plain-http (use a TLS front)
  sable daemon stop | status
  sable mcp                                   MCP server on stdio (for agent clients)
  sable info                                  host, engines, backends, capabilities
  sable docs [NAME]                           the docs, offline (AGENTS, llms, quickstart, api, support-matrix, ...)
  sable help COMMAND | COMMAND --help         usage for one command

Options: -d/--device NAME_OR_ID (or SABLE_DEVICE), --json, SABLE_ADDR (default 127.0.0.1:7480),
SABLE_HOME (default ~/.sable), SABLE_TOKEN.
Docs: https://github.com/kashyab12/keld (AGENTS.md, llms.txt, docs/). Engine commands: inspect, run FILE ENGINE, bench, sim.
Exit status: 0 ok, 1 error, 2 usage, 3 not supported by this runtime yet.";

const PRODUCT: &[&str] = &[
    "demo",
    "devicetype",
    "devicetypes",
    "frame",
    "docs",
    "runtime",
    "runtimes",
    "device",
    "devices",
    "app",
    "apps",
    "tap",
    "long-press",
    "pinch",
    "rotate",
    "open-url",
    "swipe",
    "type",
    "key",
    "button",
    "screenshot",
    "stream",
    "logs",
    "daemon",
    "mcp",
    "info",
    "status",
    "doctor",
    "help",
    "--help",
    "-h",
    "version",
    "--version",
];

/// Is this a product-layer invocation (vs. an engine command)?
pub fn is_product(args: &[String]) -> bool {
    let Some(cmd) = args.get(1) else { return true };
    if PRODUCT.contains(&cmd.as_str()) || crate::ext::for_command(cmd).is_some() {
        return true;
    }
    // Only the engine's own commands go to the engine; anything else gets the
    // product usage (exit 2), never the engine's parser.
    if matches!(cmd.as_str(), "inspect" | "bench" | "sim" | "xjit") {
        return false;
    }
    if cmd == "run" {
        // `sable run FILE ENGINE ...` stays the engine; `sable run My.app` is ours.
        return match args.get(2) {
            None => true,
            Some(p) => {
                let p = Path::new(p);
                p.is_dir()
                    || p.extension()
                        .is_some_and(|e| e == "app" || e == "zip" || e == "ipa")
            }
        };
    }
    true
}

struct Opts {
    pos: Vec<String>,
    device: Option<String>,
    json: bool,
    flags: std::collections::BTreeMap<String, String>,
    switches: Vec<String>,
}

const VALUE_FLAGS: &[&str] = &[
    "--runtime",
    "--engine",
    "--listen",
    "--token",
    "--format",
    "--output",
    "-o",
    "--frames",
    "--tail",
    "--agent",
    "--device-type",
    "--scale",
    "--type",
    "--host-libs",
    "--dyld-cache",
    "--quality",
    "--name",
    "--duration",
];

const SWITCHES: &[&str] = &[
    "frame",
    "touches",
    "svg",
    "reference",
    "accept-apple-license",
    "with-apps",
    "f",
    "follow",
    "all",
    "verbose",
    "help",
    "h",
    "insecure-plain-http",
];

/// More about a command than its usage line: what each argument and flag
/// means, with an example. Shown by `sable help CMD` and `sable CMD --help`.
fn command_details(command: &str) -> Option<String> {
    Some(match command {
        "run" => "Create (or reuse) a phone, install APP and launch it, then print where to look.
  APP              an arm64 iOS Simulator build on this host: NAME.app, or a .zip/.ipa holding one
  --type NAME      device type, e.g. 'iPhone 17 Pro' (`sable devicetype ls`); needs an imported runtime
  --runtime NAME   'iOS 27.2', '27.2' or a runtime id (`sable runtime ls`); default: sable-profile
  -d DEVICE        use this phone (name or id) instead of choosing one
  --output F.png   also save the first frame (with --frame/--touches/--scale)
Example: sable run MyApp.app --type 'iPhone 17 Pro' --runtime 'iOS 27.2' --output first.png".into(),
        "runtime" => "Import Apple's iOS Simulator runtime from your own Xcode (Sable never ships it).
  sable runtime import PATH --accept-apple-license [flags]
  PATH               any of: 'iOS 27.2.simruntime', its Contents/Resources/RuntimeRoot, or an Xcode .xip
  --reference        use PATH in place (instant; PATH must stay there). Without it, the runtime is copied
  --agent DYLIB      Sable's agent (libSableAgent.dylib, built on a Mac with scripts/build-sim-agent.sh);
                     on a Mac it is built for you. Without it apps run headless (no frames or input)
  --device-type P    one NAME.simdevicetype or a folder of them (Xcode's Profiles/DeviceTypes); on a Mac
                     every iPhone and iPad type comes along. More later: `sable devicetype import DIR`
  --host-libs DIR    macOS libsystem_* dylibs; not needed (Sable has its own)
  --with-apps        also copy the runtime's built-in apps (copy mode only, about 1 GB)
The licence is accepted once per machine and recorded under $SABLE_HOME/apple.
Example (Linux): sable runtime import /data/RuntimeRoot --reference --agent /data/libSableAgent.dylib \\
                   --device-type /data/DeviceTypes --accept-apple-license
Then: sable device create ios --type 'iPhone 17 Pro' --runtime 'iOS 27.2'".into(),
        "devicetype" | "devicetypes" => "Device types (iPhone 17 Pro, iPad Air ...) from your Xcode data: screen size, frame art, iOS versions.
  sable devicetype ls            every imported type, with its screen and minimum iOS
  sable devicetype import P      one NAME.simdevicetype or a folder of them
Use one with `sable device create NAME --type 'iPhone 17 Pro' --runtime 'iOS 27.2'`.".into(),
        "device" | "devices" => "Phones on this host.
  sable device ls [--json]                        id, name, state, device type, runtime, the running app
  sable device create [NAME] --type T --runtime R a phone of type T on runtime R (`sable devicetype ls`, `sable runtime ls`)
                     [--scale 1]                  render at 1x: much cheaper frames, same points
  sable device keyboard NAME software|hardware    keyboard for subsequent app launches
  sable device boot D | shutdown D | rm D".into(),
        "app" | "apps" => "Apps on a phone (-d DEVICE when there are several).
  sable app install PATH        .app, .zip or .ipa on this host; prints the bundle id
  sable app launch BUNDLE_ID    replaces the running app; returns after the first frame
  sable app ls | terminate | uninstall BUNDLE_ID".into(),
        "tap" | "long-press" => "Touch the screen at (X, Y) in points: the pixel coordinates of a plain screenshot.
  sable tap X Y [--output shot.png [--frame] [--touches]]
  sable long-press X Y [MS]     hold MS milliseconds (default 800)
Prints the frames the app presented in reply; 0 means nothing redrew (the touch hit nothing,
or the app is stuck: a warning says which).".into(),
        "swipe" => "Drag one finger from (X1, Y1) to (X2, Y2), in points.
  sable swipe X1 Y1 X2 Y2 [--duration MS] [--output shot.png]
  To scroll content up (see what is below), swipe from low to high y: sable swipe 200 600 200 250
  No fling: the finger rests before lifting, so lists stop where the finger stops.".into(),
        "pinch" => "Two fingers centred on (X, Y): from 100 points apart to 100*SCALE.
  sable pinch X Y SCALE [--duration MS]   SCALE > 1 zooms in".into(),
        "type" => "Type text into the focused field (tap the field first): printable ASCII, tab, newline.
  sable type 'hello world' [--output shot.png]
  Sends hardware key presses without autocorrect. You can also tap the on-screen keyboard.".into(),
        "key" => format!(
            "Press one key on the hardware keyboard.\n  sable key KEY [--output shot.png]\n  KEY: {} or one ASCII character",
            crate::keys::NAMES.join(", ")
        ),
        "button" => "Press a hardware button: home or lock (volume_up/volume_down: not supported yet).
  sable button home    the app goes to the background; launch it again to return".into(),
        "screenshot" => "Save the screen. Plain images are in points: a pixel is a tap coordinate.
  sable screenshot [FILE|-] [--format png|jpeg|raw]
  --frame          draw the phone around the screen (the output says where the screen sits in it)
  --touches        draw the last gesture's touch circles
  --scale K        image pixels per point, 0.25..3".into(),
        "logs" => "The phone's log since the latest launch: the app's output, the engine's errors, Sable's lines.
  sable logs [-f] [--tail N] [--all] [--verbose]
  --all       every launch on the phone     -f  keep following
  --verbose   include the engine's repeated \"unimplemented\" lines (hidden by default, counted)".into(),
        "frame" => "The original device-frame drawing for a device type, as SVG (default) or PNG.
  sable frame [--type NAME] [--output FILE.svg|FILE.png] [--scale K]".into(),
        "stream" => "Live video of the screen.
  sable stream                 prints the MJPEG, WebSocket and viewer URLs
  sable stream --output F      writes MJPEG [--frames N] [--frame] [--touches]".into(),
        _ => return None,
    })
}

/// The usage lines that mention `command` (for `sable help CMD`, `CMD --help`).
fn command_usage(command: &str) -> Option<String> {
    if let Some(d) = command_details(command) {
        return Some(d);
    }
    let all = usage();
    let needle = format!("sable {command}");
    let lines: Vec<&str> = all
        .lines()
        .filter(|l| {
            l.contains(&needle)
                || l.split(['|', ' ']).any(|w| w == command) && l.trim_start().starts_with("sable")
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push(
                (prev[j] + (ca != *cb) as usize)
                    .min(prev[j + 1] + 1)
                    .min(cur[j] + 1),
            );
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The closest known command, for "did you mean".
fn suggest(word: &str) -> Option<&'static str> {
    let distance = edit_distance;
    PRODUCT
        .iter()
        .copied()
        .chain(["run", "inspect", "bench", "sim", "xjit"])
        .map(|c| (distance(word, c), c))
        .filter(|(d, _)| *d <= 2)
        .min()
        .map(|(_, c)| c)
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        pos: Vec::new(),
        device: std::env::var("SABLE_DEVICE").ok().filter(|s| !s.is_empty()),
        json: false,
        flags: Default::default(),
        switches: Vec::new(),
    };
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-d" | "--device" => {
                o.device = Some(it.next().ok_or("--device needs a value")?.clone())
            }
            "--json" => o.json = true,
            f if VALUE_FLAGS.contains(&f) => {
                let v = it.next().ok_or(format!("{f} needs a value"))?;
                o.flags
                    .insert(f.trim_start_matches('-').to_string(), v.clone());
            }
            f if f.starts_with('-') && f.len() > 1 && f.parse::<f64>().is_err() => {
                let name = f.trim_start_matches('-');
                if !SWITCHES.contains(&name) {
                    let known = SWITCHES
                        .iter()
                        .map(|s| format!("--{s}"))
                        .chain(VALUE_FLAGS.iter().map(|s| s.to_string()))
                        .chain(["--json".to_string(), "--device".to_string()]);
                    return Err(
                        match known
                            .map(|k| (edit_distance(f, &k), k))
                            .filter(|(d, _)| *d <= 2)
                            .min()
                        {
                            Some((_, k)) => format!("unknown option {f}: did you mean {k}?"),
                            None => format!("unknown option {f}"),
                        },
                    );
                }
                o.switches.push(name.to_string())
            }
            _ => o.pos.push(a.clone()),
        }
    }
    Ok(o)
}

enum Fail {
    Usage(String),
    Api(ApiError),
}
impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Self {
        Fail::Api(e)
    }
}
impl From<String> for Fail {
    fn from(e: String) -> Self {
        Fail::Api(ApiError::internal(e))
    }
}

pub struct Client {
    pub addr: String,
    token: Option<String>,
}

fn is_loopback(addr: &str) -> bool {
    addr.starts_with("127.") || addr.starts_with("localhost:") || addr.starts_with("[::1]")
}

/// SABLE_ADDR is HOST:PORT of a plain-HTTP daemon. The CLI has no TLS
/// client, so a URL (the TLS front's https://HOST:7480) can't work: say how
/// to reach that daemon instead of failing to connect.
fn check_addr(addr: &str) -> Result<(), ApiError> {
    let hint = "the CLI speaks plain HTTP to HOST:PORT. Reach a remote daemon through an SSH tunnel: \
                ssh -L 7480:127.0.0.1:7480 HOST, then SABLE_ADDR=127.0.0.1:7480 and SABLE_TOKEN set \
                (`sable docs deploy`). MCP clients and agents can use https://HOST:7480/mcp directly";
    if addr.starts_with("https://") {
        return Err(ApiError::new(
            2,
            "usage",
            format!("SABLE_ADDR={addr} is an https:// URL, and the sable CLI has no TLS client"),
        )
        .hint(hint));
    }
    if addr.contains("://") || addr.contains('/') {
        return Err(
            ApiError::new(2, "usage", format!("SABLE_ADDR={addr} is not HOST:PORT")).hint(hint),
        );
    }
    Ok(())
}

impl Client {
    pub fn connect(paths: &Paths, autostart: bool) -> Result<Client, ApiError> {
        let addr = store::default_addr();
        check_addr(&addr)?;
        let token = std::env::var("SABLE_TOKEN")
            .ok()
            .or_else(|| std::fs::read_to_string(paths.token_file()).ok())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        let c = Client { addr, token };
        if c.healthy() {
            return Ok(c);
        }
        if !autostart || !is_loopback(&c.addr) {
            return Err(ApiError::new(
                503,
                "daemon_unavailable",
                format!("sabled is not answering on {}", c.addr),
            ));
        }
        paths.ensure().map_err(ApiError::internal)?;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(paths.log_file())
            .map_err(ApiError::internal)?;
        let exe = std::env::current_exe().map_err(ApiError::internal)?;
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("daemon")
            .arg("--listen")
            .arg(&c.addr)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(ApiError::internal)?)
            .stderr(log);
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        cmd.spawn()
            .map_err(|e| ApiError::internal(format!("starting sabled: {e}")))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if c.healthy() {
                return Ok(c);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(ApiError::new(
            503,
            "daemon_unavailable",
            format!(
                "sabled did not start on {} (see {})",
                c.addr,
                paths.log_file().display()
            ),
        ))
    }

    fn healthy(&self) -> bool {
        http::request(
            &self.addr,
            "GET",
            "/v1/health",
            "",
            &[],
            None,
            Some(Duration::from_secs(2)),
        )
        .map(|r| r.status == 200)
        .unwrap_or(false)
    }

    pub fn raw(
        &self,
        method: &str,
        path: &str,
        ct: &str,
        body: &[u8],
        timeout: Option<Duration>,
    ) -> Result<http::ClientResponse, ApiError> {
        http::request(
            &self.addr,
            method,
            path,
            ct,
            body,
            self.token.as_deref(),
            timeout,
        )
        .map_err(|e| ApiError::new(503, "daemon_unavailable", e))
    }

    pub fn call(&self, method: &str, path: &str, body: Option<Json>) -> Result<Json, ApiError> {
        let b = body.map(|b| b.to_string()).unwrap_or_default();
        let resp = self.raw(method, path, "application/json", b.as_bytes(), None)?;
        let status = resp.status;
        let bytes = resp.body().map_err(ApiError::internal)?;
        let text = String::from_utf8_lossy(&bytes);
        let v = Json::parse(&text).map_err(|e| {
            ApiError::internal(format!("bad reply from sabled ({status}): {e}: {text}"))
        })?;
        if status >= 400 {
            let err = ApiError::from_reply(status, &bytes);
            return Err(err);
        }
        Ok(v)
    }
}

fn dev_path(o: &Opts) -> String {
    format!(
        "/v1/devices/{}",
        http::percent_encode(o.device.as_deref().unwrap_or("_"))
    )
}

/// Resolve the device selector on the daemon (same rules as the API).
fn device_id(c: &Client, o: &Opts) -> Result<String, ApiError> {
    if let Some(d) = &o.device {
        return Ok(d.clone());
    }
    let devices = c.call("GET", "/v1/devices", None)?;
    let all = devices.as_array();
    let booted: Vec<&Json> = all
        .iter()
        .filter(|d| d.str("state") == Some("booted"))
        .collect();
    let pick: Vec<&Json> = if booted.len() == 1 {
        booted
    } else {
        all.iter().collect()
    };
    match pick.as_slice() {
        [one] => Ok(one.str("id").unwrap_or("").to_string()),
        [] => Err(ApiError::not_found("no devices yet")
            .hint("start one: `sable demo` runs the example app; `sable run My.app` runs yours")),
        many => Err(
            ApiError::invalid("several devices exist: say which one").hint(format!(
                "pass --device NAME (or set SABLE_DEVICE); devices: {}",
                many.iter()
                    .filter_map(|d| d.str("name"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        ),
    }
}

fn out(o: &Opts, v: &Json, human: impl FnOnce(&Json) -> String) {
    if o.json {
        println!("{}", v.pretty());
    } else {
        println!("{}", human(v));
    }
}

fn device_line(d: &Json) -> String {
    let app = d
        .get("app")
        .map(|a| {
            let n = a.num("frames").unwrap_or(0.0);
            format!(
                "{} ({}, {n} frame{})",
                a.str("bundle_id").unwrap_or("?"),
                if a.bool("running") == Some(true) {
                    "running".to_string()
                } else {
                    a.str("exit").unwrap_or("exited").to_string()
                },
                if n == 1.0 { "" } else { "s" }
            )
        })
        .unwrap_or_else(|| "-".into());
    let stuck = d.get("app").and_then(|a| a.str("warning")).map_or(
        "",
        |_| "  STUCK: drawing stopped (see `sable logs`; relaunch to recover)",
    );
    format!(
        "{:<10} {:<14} {:<9} {:<22} {:<13} {:<7} {app}{stuck}",
        d.str("id").unwrap_or(""),
        d.str("name").unwrap_or(""),
        d.str("state").unwrap_or(""),
        d.get("device").and_then(|t| t.str("name")).unwrap_or("-"),
        d.str("runtime_name").or(d.str("runtime")).unwrap_or(""),
        d.str("engine").unwrap_or(""),
    )
}

/// What `sable run` does: start the daemon if needed, then create/boot a
/// device, install the app and launch it. Returns the `/v1/run` reply and the
/// daemon address. Extensions use this for `--run` (e.g. `sable build --run`).
pub fn run_app_json(
    paths: &Paths,
    app: &Path,
    device: Option<&str>,
    engine: Option<&str>,
) -> Result<(Json, String), ApiError> {
    run_app_typed(paths, app, device, engine, None, None)
}

/// `run_app_json` with a device type ("iPhone 17 Pro") and runtime ("iOS 27.2").
pub fn run_app_typed(
    paths: &Paths,
    app: &Path,
    device: Option<&str>,
    engine: Option<&str>,
    device_type: Option<&str>,
    runtime: Option<&str>,
) -> Result<(Json, String), ApiError> {
    let c = Client::connect(paths, true)?;
    let body = Json::obj()
        .set("path", abs(&app.display().to_string()))
        .set("device", device)
        .set("engine", engine)
        .set("type", device_type)
        .set("runtime", runtime);
    let v = c.call("POST", "/v1/run", Some(body))?;
    Ok((v, c.addr))
}

/// `run_app_json` plus `sable run`'s output and exit status.
pub fn run_app(app: &Path, device: Option<&str>, engine: Option<&str>, json: bool) -> i32 {
    run_app_on(app, device, engine, None, None, json)
}

/// `run_app` on a device type and runtime: reuses a matching phone or makes one.
pub fn run_app_on(
    app: &Path,
    device: Option<&str>,
    engine: Option<&str>,
    device_type: Option<&str>,
    runtime: Option<&str>,
    json: bool,
) -> i32 {
    match run_app_typed(
        &Paths::from_env(),
        app,
        device,
        engine,
        device_type,
        runtime,
    ) {
        Ok((v, addr)) => {
            if json {
                println!("{}", v.pretty());
            } else {
                println!("{}", run_summary(&v, &addr));
            }
            0
        }
        Err(e) => {
            if json {
                println!("{}", e.json().pretty());
            } else {
                eprintln!("sable: {e}");
            }
            match e.code {
                "not_supported" => 3,
                "usage" => 2,
                _ => 1,
            }
        }
    }
}

fn run_summary(v: &Json, addr: &str) -> String {
    let d = v.get("device").cloned().unwrap_or_else(Json::obj);
    let l = v.get("launch").cloned().unwrap_or_else(Json::obj);
    let mut s = format!(
        "{} is running on {} ({}, {} engine, {} backend): pid {}, {} frame(s)\n",
        l.str("bundle_id").unwrap_or(""),
        d.str("name").unwrap_or(""),
        d.str("id").unwrap_or(""),
        d.str("engine").unwrap_or(""),
        d.str("backend").unwrap_or(""),
        l.num("pid").unwrap_or(0.0),
        l.num("frames").unwrap_or(0.0)
    );
    if let Some(n) = l.str("note") {
        s.push_str(&format!("note: {n}\n"));
    }
    s.push_str(&format!(
        "  sable screenshot shot.png      the screen ({}x{} points)\n  sable tap X Y                  touch\n  sable logs -f                  output\n  http://{addr}/                     live view (click to tap)",
        d.get("screen").and_then(|s| s.num("width")).unwrap_or(0.0),
        d.get("screen").and_then(|s| s.num("height")).unwrap_or(0.0),
    ));
    s
}

/// The bundled FirstFrame.app: installed under share/sable/examples, or
/// assembled from this source tree's committed SDK-free build.
pub fn demo_app(paths: &Paths) -> Result<PathBuf, ApiError> {
    if let Some(dir) = store::examples_dir() {
        let app = dir.join("FirstFrame.app");
        if app.join("Info.plist").is_file() {
            return Ok(app);
        }
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sable/fixtures");
    let exe = fixtures.join("bin/firstframe/FirstFrame-Os-llvm");
    let plist = fixtures.join("apps/FirstFrame/Info.bplist");
    if !exe.is_file() || !plist.is_file() {
        return Err(ApiError::not_found("the example app is not installed with this sable")
            .hint("reinstall with scripts/install.sh, which puts it in share/sable/examples, or pass your own: `sable run My.app`"));
    }
    let app = paths.home.join("examples/FirstFrame.app");
    std::fs::create_dir_all(&app).map_err(ApiError::internal)?;
    std::fs::copy(&plist, app.join("Info.plist")).map_err(ApiError::internal)?;
    std::fs::copy(&exe, app.join("FirstFrame")).map_err(ApiError::internal)?;
    Ok(app)
}

/// `sable help`: the core usage plus every extension's lines.
pub fn usage() -> String {
    let mut u = USAGE.to_string();
    for e in crate::ext::all() {
        u.push_str("\n\n");
        u.push_str(e.usage());
    }
    u
}

unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

/// CLI commands die quietly on a closed pipe (`sable docs | head`), like any
/// Unix tool. The daemon keeps Rust's default (ignore) so that a client that
/// disconnects cannot kill it.
fn default_sigpipe() {
    const SIGPIPE: i32 = 13;
    // SAFETY: restores the default disposition; no handler code runs.
    unsafe { signal(SIGPIPE, 0) };
}

pub fn dispatch(args: &[String]) -> i32 {
    if args.get(1).map(String::as_str) != Some("daemon") {
        default_sigpipe();
    }
    if let Some(e) = args.get(1).and_then(|c| crate::ext::for_command(c)) {
        return e.run(args);
    }
    if matches!(args.get(1).map(String::as_str), Some("--version" | "-V")) {
        println!("sable {}", store::VERSION);
        return 0;
    }
    let json = args.iter().any(|a| a == "--json");
    let command = args.get(1).cloned().unwrap_or_default();
    let usage_error = |m: String| {
        let help = command_usage(&command)
            .map(|u| format!("usage:\n{u}"))
            .unwrap_or_else(|| "`sable help` lists every command".into());
        let e = ApiError::new(2, "usage", m).hint(help);
        if json {
            println!("{}", e.json().pretty());
        } else {
            eprintln!("sable: {e}");
        }
        2
    };
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => return usage_error(e),
    };
    if o.switches.iter().any(|s| s == "help" || s == "h") {
        match o.pos.first().and_then(|c| command_usage(c)) {
            Some(u) => println!("{u}"),
            None => println!("{}", usage()),
        }
        return 0;
    }
    match run(&o) {
        Ok(()) => 0,
        Err(Fail::Usage(m)) => usage_error(m),
        Err(Fail::Api(e)) => {
            if o.json {
                println!("{}", e.json().pretty());
            } else {
                eprintln!("sable: {e}");
            }
            match e.code {
                "not_supported" => 3,
                "usage" => 2,
                _ => 1,
            }
        }
    }
}

/// `&frame=1&touches=1&scale=K` from --frame, --touches, --scale.
fn look_query(o: &Opts) -> String {
    let mut q = String::new();
    if o.switches.iter().any(|s| s == "frame") {
        q.push_str("&frame=1");
    }
    if o.switches.iter().any(|s| s == "touches") {
        q.push_str("&touches=1");
    }
    if let Some(k) = o.flags.get("scale") {
        q.push_str(&format!("&scale={}", http::percent_encode(k)));
    }
    q
}

fn arg<'a>(o: &'a Opts, i: usize, what: &str) -> Result<&'a str, Fail> {
    o.pos
        .get(i)
        .map(String::as_str)
        .ok_or_else(|| Fail::Usage(format!("missing {what}")))
}
fn number(o: &Opts, i: usize, what: &str) -> Result<f64, Fail> {
    arg(o, i, what)?
        .parse()
        .map_err(|_| Fail::Usage(format!("{what} must be a number (points)")))
}
fn abs(p: &str) -> String {
    std::path::absolute(p)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| p.to_string())
}

/// Save a screenshot of the device at `base` to `file` (format from --format
/// or the file name), with --frame/--touches/--scale. Returns what was saved.
fn save_screenshot(c: &Client, base: &str, o: &Opts, file: &str) -> Result<Json, Fail> {
    if let Some(f) = o.flags.get("format")
        && !matches!(f.as_str(), "png" | "jpeg" | "jpg" | "raw")
    {
        return Err(Fail::Usage(format!(
            "--format must be png, jpeg or raw, not {f}"
        )));
    }
    let format = o.flags.get("format").cloned().unwrap_or_else(|| {
        if file.ends_with(".jpg") || file.ends_with(".jpeg") {
            "jpeg".into()
        } else {
            "png".into()
        }
    });
    let resp = c.raw(
        "GET",
        &format!("{base}/screenshot?format={format}{}", look_query(o)),
        "",
        &[],
        None,
    )?;
    let status = resp.status;
    let header = |k: &str| resp.headers.get(k).cloned().unwrap_or_default();
    let (frame, w, h, rect) = (
        header("x-sable-frame"),
        header("x-sable-width"),
        header("x-sable-height"),
        header("x-sable-screen-rect"),
    );
    let (iw, ih) = (
        header("x-sable-image-width"),
        header("x-sable-image-height"),
    );
    let bytes = resp.body().map_err(ApiError::internal)?;
    if status >= 400 {
        return Err(Fail::Api(ApiError::from_reply(status, &bytes)));
    }
    std::fs::write(file, &bytes)
        .map_err(|e| ApiError::invalid(format!("cannot write {file}: {e}")))?;
    let num = |s: &str| s.parse::<f64>().ok();
    let mut v = Json::obj()
        .set("file", file)
        .set("frame", num(&frame))
        .set("width", num(&w))
        .set("height", num(&h))
        .set("image_width", num(&iw).or(num(&w)))
        .set("image_height", num(&ih).or(num(&h)))
        .set("bytes", bytes.len());
    let r: Vec<f64> = rect
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    if r.len() == 4 && (r[0] != 0.0 || r[1] != 0.0 || num(&iw) != num(&w)) {
        v = v.set(
            "screen_in_image",
            Json::obj()
                .set("x", r[0])
                .set("y", r[1])
                .set("width", r[2])
                .set("height", r[3]),
        );
    }
    Ok(v)
}

fn shot_line(v: &Json) -> String {
    let (file, frame) = (v.str("file").unwrap_or(""), v.num("frame").unwrap_or(0.0));
    let (w, h) = (
        v.num("width").unwrap_or(0.0),
        v.num("height").unwrap_or(0.0),
    );
    match v.get("screen_in_image") {
        Some(r) => format!(
            "{file}: {}x{} image, frame {frame}; the {w}x{h}-point screen is at ({}, {}) in it (scale {}): subtract that, then divide by the scale, to get tap coordinates",
            v.num("image_width").unwrap_or(0.0),
            v.num("image_height").unwrap_or(0.0),
            r.num("x").unwrap_or(0.0),
            r.num("y").unwrap_or(0.0),
            r.num("width").unwrap_or(w) / w.max(1.0),
        ),
        None => format!("{file}: {w}x{h} points, frame {frame} (pixels = tap coordinates)"),
    }
}

/// One line for an action's result, plus its warning and screenshot.
fn action_line(what: &str, v: &Json) -> String {
    let mut s = format!(
        "{what}: frame {}, {} new frame(s){}",
        v.num("frame").unwrap_or(0.0),
        v.num("frames_presented").unwrap_or(0.0),
        if v.bool("settled") == Some(false) {
            " (the screen had not settled)"
        } else {
            ""
        }
    );
    if let Some(n) = v.num("characters") {
        s.push_str(&format!(", {n} characters sent"));
    }
    if let Some(w) = v.str("warning") {
        s.push_str(&format!("\nwarning: {w}"));
    }
    if let Some(shot) = v.get("screenshot") {
        s.push('\n');
        s.push_str(&shot_line(shot));
    }
    s
}

fn run(o: &Opts) -> Result<(), Fail> {
    let paths = Paths::from_env();
    let cmd = o.pos.first().map(String::as_str).unwrap_or("help");
    let sub = o.pos.get(1).map(String::as_str);
    let client = || Client::connect(&paths, true);
    match cmd {
        "help" | "--help" | "-h" => {
            match sub.and_then(command_usage) {
                Some(u) => println!("{u}"),
                None => println!("{}", usage()),
            }
            Ok(())
        }
        "docs" => {
            let Some(dir) = store::docs_dir() else {
                return Err(Fail::Api(ApiError::not_found("the docs are not installed with this sable")
                    .hint("read them online: https://github.com/kashyab12/keld (AGENTS.md, llms.txt, docs/)")));
            };
            match sub {
                None => {
                    const START: &[&str] = &[
                        "real-apps",
                        "AGENTS",
                        "llms",
                        "quickstart",
                        "api",
                        "support-matrix",
                        "cli",
                        "deploy",
                        "security",
                        "real-runtime",
                        "firstframe",
                    ];
                    println!("Docs in {} (`sable docs NAME` prints one).", dir.display());
                    println!("Start here:\n  {}", START.join("  "));
                    let rest: Vec<String> = store::doc_names(&dir)
                        .into_iter()
                        .filter(|n| !START.contains(&n.as_str()))
                        .collect();
                    println!("Engine internals:\n  {}", rest.join("  "));
                }
                Some(name) => {
                    let path = store::doc_path(&dir, name).ok_or_else(|| {
                        ApiError::not_found(format!("no doc named {name}"))
                            .hint("`sable docs` lists them")
                    })?;
                    print!(
                        "{}",
                        std::fs::read_to_string(&path).map_err(ApiError::internal)?
                    );
                }
            }
            Ok(())
        }
        "version" | "--version" => {
            println!("sable {}", store::VERSION);
            Ok(())
        }
        "daemon" => match sub {
            Some("stop") => {
                let c = Client::connect(&paths, false)?;
                c.call("POST", "/v1/shutdown", None)?;
                println!("sabled on {} stopped", c.addr);
                Ok(())
            }
            Some("status") => {
                let c = Client::connect(&paths, false)?;
                let info = c.call("GET", "/v1/info", None)?;
                out(o, &info, |i| {
                    format!(
                        "sabled {} on {} (home {})",
                        i.str("version").unwrap_or(""),
                        i.str("addr").unwrap_or(""),
                        i.str("home").unwrap_or("")
                    )
                });
                Ok(())
            }
            Some(other) => Err(Fail::Usage(format!("unknown daemon command {other}"))),
            None => {
                let listen = o
                    .flags
                    .get("listen")
                    .cloned()
                    .unwrap_or_else(store::default_addr);
                crate::daemon::serve(
                    paths,
                    crate::daemon::ServeOptions {
                        listen,
                        token: o.flags.get("token").cloned(),
                        insecure_plain_http: o.switches.iter().any(|s| s == "insecure-plain-http"),
                    },
                )?;
                Ok(())
            }
        },
        "mcp" => {
            let c = client()?;
            mcp_stdio(&c)?;
            Ok(())
        }
        "info" | "status" | "doctor" => {
            let c = client()?;
            let info = c.call("GET", "/v1/info", None)?;
            let rts = c.call("GET", "/v1/runtimes", None)?;
            let v = info.set("runtimes", rts);
            out(o, &v, |v| {
                let host = v.get("host").cloned().unwrap_or_else(Json::obj);
                let mut s = format!(
                    "sabled {} on {}\nhost: {}/{}; engines: {}; default {}\nprofile providers: {}\nreal iOS runtime backend: {}\nruntimes:",
                    v.str("version").unwrap_or(""),
                    v.str("addr").unwrap_or(""),
                    host.str("os").unwrap_or(""),
                    host.str("arch").unwrap_or(""),
                    host.get("engines")
                        .map(|e| e
                            .as_array()
                            .iter()
                            .filter_map(|x| x.as_str())
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default(),
                    host.str("default_engine").unwrap_or(""),
                    v.str("profile_providers")
                        .unwrap_or("NOT FOUND (set SABLE_PROFILE_DIR)"),
                    if v.bool("sim_backend") == Some(true) {
                        "available (frames and input; import a runtime: `sable docs real-apps`)"
                    } else {
                        "Linux arm64 only"
                    },
                );
                for r in v
                    .get("runtimes")
                    .map(|r| r.as_array().to_vec())
                    .unwrap_or_default()
                {
                    s.push_str(&format!(
                        "\n  {:<28} {:<14} {}",
                        r.str("id").unwrap_or(""),
                        r.str("kind").unwrap_or(""),
                        if r.bool("ready") == Some(true) {
                            "ready".to_string()
                        } else {
                            format!("not ready: {}", r.str("problem").unwrap_or(""))
                        }
                    ));
                }
                s
            });
            Ok(())
        }
        "runtime" | "runtimes" => match sub.unwrap_or("ls") {
            "ls" | "list" => {
                let v = Json::Arr(runtime::list(&paths));
                out(o, &v, |v| {
                    v.as_array()
                        .iter()
                        .map(|r| {
                            format!(
                                "{:<28} {:<14} {:<6} {}",
                                r.str("id").unwrap_or(""),
                                r.str("kind").unwrap_or(""),
                                if r.bool("ready") == Some(true) {
                                    "ready"
                                } else {
                                    "-"
                                },
                                r.str("root").or(r.str("providers")).unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                Ok(())
            }
            "import" => {
                let path = arg(
                    o,
                    2,
                    "runtime path (.simruntime, RuntimeRoot, Xcode.app or .xip)",
                )?;
                let opts = runtime::ImportOptions {
                    path: PathBuf::from(path),
                    reference: o.switches.iter().any(|s| s == "reference"),
                    host_libs: o.flags.get("host-libs").map(PathBuf::from),
                    dyld_cache: o.flags.get("dyld-cache").map(PathBuf::from),
                    accept_license: o.switches.iter().any(|s| s == "accept-apple-license"),
                    with_apps: o.switches.iter().any(|s| s == "with-apps"),
                    agent: o.flags.get("agent").map(PathBuf::from),
                    device_type: o.flags.get("device-type").map(PathBuf::from),
                };
                if !crate::apple::license_accepted(&paths) {
                    // Shown until accepted once; the acceptance covers every Apple import.
                    if opts.accept_license {
                        eprintln!(
                            "Apple licence: accepted with --accept-apple-license, recorded once for this machine in {}. The notice you accepted:\n{}\n",
                            crate::apple::root(&paths)
                                .join("LICENSE-ACCEPTED")
                                .display(),
                            runtime::LICENSE_NOTICE
                        );
                    } else {
                        eprintln!("{}\n", runtime::LICENSE_NOTICE);
                        return Err(Fail::Api(ApiError::new(
                            412,
                            "license_not_accepted",
                            "read the notice above, then re-run with --accept-apple-license",
                        )));
                    }
                }
                if !opts.reference {
                    eprintln!(
                        "copying the runtime into {} (this can take minutes; --reference records its path instead)",
                        paths.runtimes().display()
                    );
                }
                let v = runtime::import(&paths, &opts)?;
                out(o, &v, |v| {
                    let mut s = format!(
                        "imported {} ({} {}, {} mode)",
                        v.str("id").unwrap_or(""),
                        v.str("version").unwrap_or(""),
                        v.str("build").unwrap_or(""),
                        v.str("mode").unwrap_or("")
                    );
                    match (v.str("agent"), v.str("agent_problem")) {
                        (Some(a), _) => s.push_str(&format!("\n  agent: {a} (frames and input)")),
                        (None, Some(p)) => s.push_str(&format!("\n  agent: none: {p}")),
                        _ => {}
                    }
                    if let Some(n) = v.num("device_types_imported") {
                        s.push_str(&format!(
                            "\n  device types: {n} imported (`sable devicetype ls`); default {}",
                            v.str("default_device_type").unwrap_or("-")
                        ));
                    }
                    if let Some(p) = v.str("problem") {
                        s.push_str(&format!("\nnot ready: {p}"));
                    } else {
                        s.push_str(&format!(
                            "\nnext: sable device create phone --type '{}' --runtime 'iOS {}'",
                            v.str("default_device_type").unwrap_or("iPhone 17 Pro"),
                            v.str("version").unwrap_or("")
                        ));
                    }
                    s
                });
                Ok(())
            }
            "rm" | "remove" => {
                let id = arg(o, 2, "runtime id")?;
                let v = runtime::remove(&paths, id)?;
                out(o, &v, |_| format!("removed {id}"));
                Ok(())
            }
            other => Err(Fail::Usage(format!("unknown runtime command {other}"))),
        },
        "device" | "devices" => {
            let c = client()?;
            match sub.unwrap_or("ls") {
                "ls" | "list" => {
                    let v = c.call("GET", "/v1/devices", None)?;
                    out(o, &v, |v| {
                        let mut lines = vec![format!(
                            "{:<10} {:<14} {:<9} {:<22} {:<13} {:<7} {}",
                            "ID", "NAME", "STATE", "DEVICE", "RUNTIME", "ENGINE", "APP"
                        )];
                        lines.extend(v.as_array().iter().map(device_line));
                        lines.join("\n")
                    });
                }
                "create" => {
                    let body = Json::obj()
                        .set(
                            "name",
                            o.pos.get(2).cloned().or(o.flags.get("name").cloned()),
                        )
                        .set("runtime", o.flags.get("runtime").cloned())
                        .set("type", o.flags.get("type").cloned())
                        .set("engine", o.flags.get("engine").cloned())
                        .set(
                            "scale",
                            o.flags.get("scale").and_then(|v| v.parse::<f64>().ok()),
                        );
                    let v = c.call("POST", "/v1/devices", Some(body))?;
                    out(o, &v, |d| {
                        format!(
                            "created {} ({}) on {}",
                            d.str("name").unwrap_or(""),
                            d.str("id").unwrap_or(""),
                            d.str("runtime").unwrap_or("")
                        )
                    });
                }
                "keyboard" => {
                    let usage =
                        || Fail::Usage("sable device keyboard NAME software|hardware".into());
                    let device = o.pos.get(2).ok_or_else(usage)?;
                    let mode = o.pos.get(3).ok_or_else(usage)?;
                    let path = format!("/v1/devices/{}/keyboard", http::percent_encode(device));
                    let v = c.call("POST", &path, Some(Json::obj().set("mode", mode.as_str())))?;
                    out(o, &v, |_| {
                        format!("{device} will use the {mode} keyboard on its next app launch")
                    });
                }
                verb @ ("boot" | "shutdown" | "rm" | "delete") => {
                    let d = match o.pos.get(2).cloned().or(o.device.clone()) {
                        Some(d) => d,
                        None if matches!(verb, "rm" | "delete") => {
                            return Err(Fail::Usage(
                                "name the device to delete: `sable device rm NAME`".into(),
                            ));
                        }
                        None => device_id(&c, o)?,
                    };
                    let path = format!("/v1/devices/{}", http::percent_encode(&d));
                    let v = match verb {
                        "boot" => c.call("POST", &format!("{path}/boot"), None)?,
                        "shutdown" => c.call("POST", &format!("{path}/shutdown"), None)?,
                        _ => c.call("DELETE", &path, None)?,
                    };
                    out(o, &v, |v| {
                        if verb == "boot" || verb == "shutdown" {
                            device_line(v)
                        } else {
                            format!("deleted {d}")
                        }
                    });
                }
                other => return Err(Fail::Usage(format!("unknown device command {other}"))),
            }
            Ok(())
        }
        "app" | "apps" => {
            let c = client()?;
            let mut o2 = Opts {
                pos: vec![],
                device: o.device.clone(),
                json: o.json,
                flags: o.flags.clone(),
                switches: vec![],
            };
            o2.device = Some(device_id(&c, o)?);
            let base = dev_path(&o2);
            match sub.unwrap_or("ls") {
                "ls" | "list" => {
                    let v = c.call("GET", &format!("{base}/apps"), None)?;
                    out(o, &v, |v| {
                        v.as_array()
                            .iter()
                            .map(|a| {
                                format!(
                                    "{:<36} {:<20} {}",
                                    a.str("bundle_id").unwrap_or(""),
                                    a.str("name").unwrap_or(""),
                                    if a.bool("running") == Some(true) {
                                        "running"
                                    } else {
                                        ""
                                    }
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                }
                "install" => {
                    let p = abs(arg(o, 2, "app path")?);
                    let v = c.call(
                        "POST",
                        &format!("{base}/apps"),
                        Some(Json::obj().set("path", p)),
                    )?;
                    for w in v
                        .get("warnings")
                        .map(|w| w.as_array().to_vec())
                        .unwrap_or_default()
                    {
                        eprintln!("warning: {}", w.as_str().unwrap_or(""));
                    }
                    out(o, &v, |v| {
                        format!("installed {}", v.str("bundle_id").unwrap_or(""))
                    });
                }
                "launch" => {
                    let b = arg(o, 2, "bundle id")?;
                    let v = c.call(
                        "POST",
                        &format!("{base}/apps/{}/launch", http::percent_encode(b)),
                        None,
                    )?;
                    out(o, &v, |v| {
                        format!(
                            "launched {} (pid {}, {} frame(s))",
                            v.str("bundle_id").unwrap_or(""),
                            v.num("pid").unwrap_or(0.0),
                            v.num("frames").unwrap_or(0.0)
                        )
                    });
                }
                "terminate" | "stop" => {
                    let v = match o.pos.get(2) {
                        Some(b) => c.call(
                            "POST",
                            &format!("{base}/apps/{}/terminate", http::percent_encode(b)),
                            None,
                        )?,
                        None => c.call("POST", &format!("{base}/terminate"), None)?,
                    };
                    out(o, &v, |v| {
                        format!(
                            "terminated {} ({})",
                            v.str("terminated").unwrap_or(""),
                            v.str("exit").unwrap_or("")
                        )
                    });
                }
                "uninstall" | "rm" => {
                    let b = arg(o, 2, "bundle id")?;
                    let v = c.call(
                        "DELETE",
                        &format!("{base}/apps/{}", http::percent_encode(b)),
                        None,
                    )?;
                    out(o, &v, |_| format!("uninstalled {b}"));
                }
                other => return Err(Fail::Usage(format!("unknown app command {other}"))),
            }
            Ok(())
        }
        "devicetype" | "devicetypes" => match sub.unwrap_or("ls") {
            "ls" | "list" => {
                let types = crate::devicetype::list(&paths);
                let v = Json::Arr(types.iter().map(crate::devicetype::json).collect());
                out(o, &v, |_| {
                    if types.is_empty() {
                        return "no device types yet: they come with `sable runtime import` on a Mac, or `sable devicetype import DIR`".into();
                    }
                    types
                        .iter()
                        .map(|t| {
                            let s = &t.spec;
                            format!(
                                "{:<36} {:>4}x{:<4} @{}x  {:<15} iOS {}+",
                                t.name,
                                s.width,
                                s.height,
                                s.scale,
                                format!("{:?}", s.cutout).to_lowercase(),
                                t.min_runtime.as_deref().unwrap_or("?")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                Ok(())
            }
            "import" => {
                let src = arg(o, 2, "a NAME.simdevicetype or a directory of them")?;
                let names = crate::devicetype::import(&paths, Path::new(src))?;
                let v = Json::obj().set("imported", names.clone());
                out(o, &v, |_| format!("imported {} device types", names.len()));
                Ok(())
            }
            other => Err(Fail::Usage(format!("unknown devicetype command {other}"))),
        },
        "frame" => {
            // The original device-frame drawing for a type, as SVG (default) or PNG.
            let spec = match o.flags.get("type") {
                Some(t) => {
                    crate::devicetype::find(&paths, t)
                        .ok_or_else(|| {
                            ApiError::not_found(format!("no device type {t:?}"))
                                .hint("`sable devicetype ls` lists them")
                        })?
                        .spec
                }
                None => crate::frame::DeviceSpec::generic("Sable profile", 390.0, 844.0, 40.0),
            };
            let output = o.flags.get("output").cloned().unwrap_or_else(|| "-".into());
            if output.ends_with(".png") {
                let k = o
                    .flags
                    .get("scale")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2.0);
                let (sw, sh) = (spec.width.ceil() as usize, spec.height.ceil() as usize);
                let black = [0u8, 0, 0, 255].repeat(sw * sh);
                let (px, w, h, _) = crate::frame::compose(&spec, &black, sw, sh, &[], k);
                std::fs::write(&output, codec::png_from_bgra(&px, w, h))
                    .map_err(ApiError::internal)?;
                println!("{output}: {w}x{h} ({} at {k} px/pt)", spec.name);
            } else {
                let svg = crate::frame::svg(&spec, None);
                if output == "-" {
                    print!("{svg}");
                } else {
                    std::fs::write(&output, svg).map_err(ApiError::internal)?;
                    println!("{output}: {}", spec.name);
                }
            }
            Ok(())
        }
        "demo" => {
            let app = demo_app(&paths)?;
            let (v, addr) = run_app_json(
                &paths,
                &app,
                o.device.as_deref(),
                o.flags.get("engine").map(String::as_str),
            )?;
            out(o, &v, |v| {
                format!(
                    "{}\n\nFirstFrame is red. Tap the left half for blue, the right half for green:\n  sable tap 100 400 && sable screenshot left.png\n  sable tap 300 400 && sable screenshot right.png",
                    run_summary(v, &addr)
                )
            });
            Ok(())
        }
        "run" => {
            let path = o.pos.get(1).ok_or_else(|| {
                Fail::Usage("missing the app path (.app, .zip or .ipa); `sable demo` runs the bundled example".into())
            })?;
            let (v, addr) = run_app_typed(
                &paths,
                Path::new(path),
                o.device.as_deref(),
                o.flags.get("engine").map(String::as_str),
                o.flags.get("type").map(String::as_str),
                o.flags.get("runtime").map(String::as_str),
            )?;
            let v = match o.flags.get("output") {
                Some(file) => {
                    let c = client()?;
                    let id = v
                        .get("device")
                        .and_then(|d| d.str("id"))
                        .unwrap_or("")
                        .to_string();
                    v.set(
                        "screenshot",
                        save_screenshot(&c, &format!("/v1/devices/{id}"), o, file)?,
                    )
                }
                None => v,
            };
            out(o, &v, |v| {
                let mut s = run_summary(v, &addr);
                if let Some(shot) = v.get("screenshot") {
                    s.push_str(&format!("\n{}", shot_line(shot)));
                }
                s
            });
            Ok(())
        }
        "tap" | "long-press" | "swipe" | "pinch" | "rotate" | "type" | "key" | "button"
        | "open-url" => {
            let c = client()?;
            let o2 = Opts {
                pos: vec![],
                device: Some(device_id(&c, o)?),
                json: o.json,
                flags: Default::default(),
                switches: vec![],
            };
            let duration = o.flags.get("duration").and_then(|d| d.parse::<f64>().ok());
            let (body, what) = match cmd {
                "tap" | "long-press" => {
                    let (x, y) = (number(o, 1, "x")?, number(o, 2, "y")?);
                    let mut b = Json::obj().set("x", x).set("y", y);
                    if cmd == "long-press" {
                        let ms = o
                            .pos
                            .get(3)
                            .and_then(|m| m.parse::<f64>().ok())
                            .or(duration)
                            .unwrap_or(800.0);
                        b = b.set("duration_ms", ms);
                    }
                    (b, format!("{cmd} ({x}, {y})"))
                }
                "swipe" => {
                    let (x1, y1, x2, y2) = (
                        number(o, 1, "x1")?,
                        number(o, 2, "y1")?,
                        number(o, 3, "x2")?,
                        number(o, 4, "y2")?,
                    );
                    (
                        Json::obj()
                            .set("start_x", x1)
                            .set("start_y", y1)
                            .set("end_x", x2)
                            .set("end_y", y2)
                            .set("duration_ms", duration),
                        format!("swipe ({x1}, {y1}) -> ({x2}, {y2})"),
                    )
                }
                "pinch" => {
                    let (x, y, k) = (
                        number(o, 1, "x")?,
                        number(o, 2, "y")?,
                        number(o, 3, "scale")?,
                    );
                    (
                        Json::obj()
                            .set("x", x)
                            .set("y", y)
                            .set("scale", k)
                            .set("duration_ms", duration),
                        format!("pinch x{k} at ({x}, {y})"),
                    )
                }
                "rotate" => {
                    let r = arg(o, 1, "orientation")?;
                    (Json::obj().set("orientation", r), format!("rotate {r}"))
                }
                "type" => {
                    let t = arg(o, 1, "text")?;
                    (Json::obj().set("text", t), format!("type {t:?}"))
                }
                "key" => {
                    let k = arg(o, 1, "key")?;
                    (Json::obj().set("key", k), format!("key {k}"))
                }
                "open-url" => {
                    let u = arg(o, 1, "url")?;
                    (Json::obj().set("url", u), format!("open-url {u}"))
                }
                _ => {
                    let b = arg(o, 1, "button name")?;
                    (Json::obj().set("button", b), format!("button {b}"))
                }
            };
            let route = match cmd {
                "open-url" => "open_url",
                "long-press" => "long_press",
                c => c,
            };
            let base = dev_path(&o2);
            let mut v = c.call("POST", &format!("{base}/{route}"), Some(body))?;
            if let Some(file) = o.flags.get("output") {
                v = v.set("screenshot", save_screenshot(&c, &base, o, file)?);
            }
            out(o, &v, |v| action_line(&what, v));
            Ok(())
        }
        "screenshot" => {
            if let Some(f) = o.flags.get("format")
                && !matches!(f.as_str(), "png" | "jpeg" | "jpg" | "raw")
            {
                return Err(Fail::Usage(format!(
                    "--format must be png, jpeg or raw, not {f}"
                )));
            }
            let c = client()?;
            let o2 = Opts {
                pos: vec![],
                device: Some(device_id(&c, o)?),
                json: o.json,
                flags: Default::default(),
                switches: vec![],
            };
            let file = o
                .pos
                .get(1)
                .cloned()
                .unwrap_or_else(|| "screenshot.png".into());
            let base = dev_path(&o2);
            if file == "-" {
                let format = o
                    .flags
                    .get("format")
                    .cloned()
                    .unwrap_or_else(|| "png".into());
                let resp = c.raw(
                    "GET",
                    &format!("{base}/screenshot?format={format}{}", look_query(o)),
                    "",
                    &[],
                    None,
                )?;
                let status = resp.status;
                let bytes = resp.body().map_err(ApiError::internal)?;
                if status >= 400 {
                    return Err(Fail::Api(ApiError::from_reply(status, &bytes)));
                }
                std::io::stdout()
                    .write_all(&bytes)
                    .map_err(ApiError::internal)?;
            } else {
                let v = save_screenshot(&c, &base, o, &file)?;
                out(o, &v, shot_line);
            }
            Ok(())
        }
        "stream" => {
            let c = client()?;
            let o2 = Opts {
                pos: vec![],
                device: Some(device_id(&c, o)?),
                json: o.json,
                flags: Default::default(),
                switches: vec![],
            };
            let base = dev_path(&o2);
            match o.flags.get("output").or(o.flags.get("o")) {
                None => {
                    let v = Json::obj()
                        .set("mjpeg", format!("http://{}{base}/stream", c.addr))
                        .set("websocket", format!("ws://{}{base}/ws", c.addr))
                        .set("viewer", format!("http://{}/", c.addr));
                    out(o, &v, |v| {
                        format!(
                            "MJPEG:     {}\nWebSocket: {} (binary JPEG frames; send {{\"type\":\"tap\",\"x\":..,\"y\":..}})\nViewer:    {}\n(--output FILE|- writes the MJPEG stream)",
                            v.str("mjpeg").unwrap_or(""),
                            v.str("websocket").unwrap_or(""),
                            v.str("viewer").unwrap_or("")
                        )
                    });
                }
                Some(file) => {
                    let frames = o.flags.get("frames").cloned().unwrap_or_else(|| "0".into());
                    let q = if frames == "0" {
                        String::new()
                    } else {
                        format!("?frames={frames}")
                    };
                    let q = if q.is_empty() {
                        format!("?x=1{}", look_query(o))
                    } else {
                        format!("{q}{}", look_query(o))
                    };
                    let resp = c.raw("GET", &format!("{base}/stream{q}"), "", &[], None)?;
                    if resp.status >= 400 {
                        let status = resp.status;
                        let body = resp.body().unwrap_or_default();
                        return Err(Fail::Api(ApiError::from_reply(status, &body)));
                    }
                    let mut reader = resp.reader;
                    let mut sink: Box<dyn Write> = if file == "-" {
                        Box::new(std::io::stdout())
                    } else {
                        Box::new(std::fs::File::create(file).map_err(ApiError::internal)?)
                    };
                    std::io::copy(&mut reader, &mut sink).map_err(ApiError::internal)?;
                }
            }
            Ok(())
        }
        "logs" => {
            let c = client()?;
            let o2 = Opts {
                pos: vec![],
                device: Some(device_id(&c, o)?),
                json: false,
                flags: Default::default(),
                switches: vec![],
            };
            let tail = o.flags.get("tail").cloned().unwrap_or_else(|| "200".into());
            let follow = o.switches.iter().any(|s| s == "f" || s == "follow");
            let resp = c.raw(
                "GET",
                &(format!(
                    "{}/logs?tail={tail}{}{}",
                    dev_path(&o2),
                    if follow { "&follow=1" } else { "" },
                    if o.switches.iter().any(|s| s == "all") {
                        "&all=1"
                    } else {
                        ""
                    },
                ) + if o.switches.iter().any(|s| s == "verbose") {
                    "&verbose=1"
                } else {
                    ""
                }),
                "",
                &[],
                None,
            )?;
            let mut reader = resp.reader;
            let mut buf = Vec::new();
            if follow {
                std::io::copy(&mut reader, &mut std::io::stdout()).map_err(ApiError::internal)?;
            } else {
                reader.read_to_end(&mut buf).map_err(ApiError::internal)?;
                std::io::stdout()
                    .write_all(&buf)
                    .map_err(ApiError::internal)?;
            }
            Ok(())
        }
        other => Err(Fail::Usage(match suggest(other) {
            Some(s) => format!("unknown command {other}: did you mean `sable {s}`?"),
            None => format!("unknown command {other}"),
        })),
    }
}

/// Newline-delimited JSON-RPC on stdio, forwarded to the daemon's /mcp.
fn mcp_stdio(c: &Client) -> Result<(), ApiError> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(ApiError::internal)?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = c.raw("POST", "/mcp", "application/json", line.as_bytes(), None)?;
        if resp.status == 202 {
            continue;
        }
        let body = resp.body().map_err(ApiError::internal)?;
        let text = String::from_utf8_lossy(&body);
        let text = text.trim();
        if !text.is_empty() {
            writeln!(stdout, "{text}").map_err(ApiError::internal)?;
            stdout.flush().map_err(ApiError::internal)?;
        }
    }
    Ok(())
}
