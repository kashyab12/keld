//! `sabled`: owns devices and their running apps, and serves the HTTP/JSON
//! API, MJPEG and WebSocket streams, and MCP (`POST /mcp`) on one port.
use crate::codec;
use crate::error::ApiError;
use crate::http::{self, Request};
use crate::instance::{self, Frame, Instance, PROFILE_HEIGHT, PROFILE_WIDTH};
use crate::json::Json;
use crate::runtime;
use crate::store::{self, PROFILE_RUNTIME, Paths};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const INPUT_TIMEOUT: Duration = Duration::from_secs(10);

pub const RENDER_GAP: &str = "this runtime has no Sable agent, so the app runs headless (no frames or input): re-import the runtime with --agent DYLIB (built on a Mac with scripts/build-sim-agent.sh)";

struct Device {
    record: Json,
    booted: bool,
    app: Option<Arc<Instance>>,
    launches: u64,
}

pub struct Daemon {
    pub paths: Paths,
    pub token: Option<String>,
    pub addr: Mutex<String>,
    devices: Mutex<BTreeMap<String, Device>>,
}

/// A device's screen: points, and the pixels per point frames are rendered at.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub width: f64,
    pub height: f64,
    pub scale: u32,
}
impl Screen {
    fn json(&self) -> Json {
        Json::obj()
            .set("width", self.width)
            .set("height", self.height)
            .set("scale", self.scale)
            .set("units", "points")
    }
    fn width_px(&self) -> u32 {
        (self.width * self.scale as f64).round() as u32
    }
    fn height_px(&self) -> u32 {
        (self.height * self.scale as f64).round() as u32
    }
}

pub const SWIPE_NOTE: &str = "swipes move the finger at 60 Hz and rest it for 0.16 s before lifting, so they scroll without momentum: a fling's deceleration stalls the app's update cycle under Sable for now";

/// Which operations work for a runtime kind on this host, and why not.
/// `agent`: an imported runtime has Sable's agent (frames and input).
pub fn capabilities(kind: &str, agent: bool) -> Json {
    let yes = || Json::obj().set("supported", true);
    let note = |n: &str| Json::obj().set("supported", true).set("note", n);
    let no = |why: &str| Json::obj().set("supported", false).set("reason", why);
    if kind == "profile" {
        let touch_only = "the sable-profile runtime delivers touch began and ended only, with no touch moves; tap and long_press work";
        Json::obj()
            .set("launch", yes())
            .set("terminate", yes())
            .set("screenshot", yes())
            .set("tap", yes())
            .set("long_press", yes())
            .set("stream", yes())
            .set(
                "set_keyboard_mode",
                no("the sable-profile runtime has no keyboard"),
            )
            .set("logs", yes())
            .set("swipe", no(touch_only))
            .set("pinch", no(touch_only))
            .set(
                "type_text",
                no("the sable-profile runtime has no keyboard or text input"),
            )
            .set(
                "press_key",
                no("the sable-profile runtime has no keyboard or text input"),
            )
            .set(
                "press_button",
                no("the sable-profile runtime has no home screen or hardware buttons"),
            )
            .set("rotate", no("the sable-profile screen is fixed portrait"))
            .set(
                "open_url",
                no("the sable-profile runtime has no URL handling"),
            )
    } else if store::sim_backend_available() && agent {
        let mut caps = Json::obj()
            .set("launch", yes())
            .set("terminate", yes())
            .set("logs", yes())
            .set("screenshot", yes())
            .set("stream", yes())
            .set("tap", yes())
            .set("long_press", yes())
            .set("set_keyboard_mode", yes())
            .set("swipe", note(SWIPE_NOTE))
            .set("pinch", yes())
            .set("type_text", note("keys go through UIKit's hardware-keyboard path; the text reaches the first responder through UIKeyInput (no autocorrect or predictive text: the keyboard's input manager runs in an InputUI process Sable does not have)"))
            .set("press_key", yes())
            .set("press_button", note("home and lock move the app to the background (lock again, or launch_app, to return); volume buttons are not supported: there is no system volume service"))
            .set("rotate", note("portrait and both landscapes; frames turn with the app (wider than tall in landscape) and taps use the turned screen's points. portrait_upside_down only changes the interface orientation when the app supports it (Face ID iPhones do not)"))
            .set("open_url", no("opening URLs needs LaunchServices and SpringBoard, which Sable does not provide yet"));
        for &(service, reason) in instance::VIEW_SERVICE_LIMITS {
            caps = caps.set(service, no(reason));
        }
        caps
    } else if store::sim_backend_available() {
        let why = "this runtime has no Sable agent, so apps run headless: build it on a Mac (scripts/build-sim-agent.sh) and re-import the runtime with --agent DYLIB";
        let mut caps = Json::obj()
            .set("launch", yes())
            .set("terminate", yes())
            .set("logs", yes());
        for op in [
            "screenshot",
            "stream",
            "tap",
            "long_press",
            "swipe",
            "pinch",
            "set_keyboard_mode",
            "type_text",
            "press_key",
            "press_button",
            "rotate",
            "open_url",
        ] {
            caps = caps.set(op, no(why));
        }
        caps
    } else {
        let why = "the real iOS runtime backend runs on Linux arm64 only (it executes simulator code natively)";
        let mut caps = Json::obj();
        for op in [
            "launch",
            "terminate",
            "logs",
            "screenshot",
            "stream",
            "tap",
            "long_press",
            "swipe",
            "pinch",
            "set_keyboard_mode",
            "type_text",
            "press_key",
            "press_button",
            "rotate",
            "open_url",
        ] {
            caps = caps.set(op, no(why));
        }
        caps
    }
}

/// The agent's status bar settings (SABLE_STATUS_*) from a phone's record.
fn status_bar_env(record: &Json) -> Vec<(String, String)> {
    let Some(sb) = record.get("status_bar") else {
        return Vec::new();
    };
    let mut v = Vec::new();
    if let Some(t) = sb.str("time") {
        v.push(("SABLE_STATUS_TIME", t.to_string()));
    }
    for (k, e) in [
        ("battery", "SABLE_STATUS_BATTERY"),
        ("wifi", "SABLE_STATUS_WIFI"),
    ] {
        if let Some(n) = sb.num(k) {
            v.push((e, (n as i64).to_string()));
        }
    }
    for (k, e) in [
        ("charging", "SABLE_STATUS_CHARGING"),
        ("cellular", "SABLE_STATUS_CELLULAR"),
    ] {
        if let Some(b) = sb.bool(k) {
            v.push((e, if b { "1" } else { "0" }.to_string()));
        }
    }
    v.into_iter()
        .map(|(k, val)| (format!("SIMCTL_CHILD_{k}"), val))
        .collect()
}

fn require(caps: &Json, op: &str) -> Result<(), ApiError> {
    let c = caps.get(op).cloned().unwrap_or(Json::Null);
    if c.bool("supported") == Some(true) {
        Ok(())
    } else {
        Err(ApiError::not_supported(format!(
            "{op}: {}",
            c.str("reason").unwrap_or("not supported")
        )))
    }
}

pub struct AppInfo {
    pub bundle_id: String,
    pub name: String,
    pub executable: PathBuf,
    pub path: PathBuf,
    pub info: Json,
}

/// A regular file directly inside the bundle (not a symlink), at most `limit` bytes.
fn bundle_file(bundle: &Path, name: &str, limit: u64) -> Result<PathBuf, ApiError> {
    let path = bundle.join(name);
    let meta = std::fs::symlink_metadata(&path).map_err(|e| {
        ApiError::invalid(format!("{} has no {name} ({e})", bundle.display()))
            .hint("an .app bundle holds Info.plist and the executable named by CFBundleExecutable at its top level")
    })?;
    if !meta.file_type().is_file() {
        return Err(ApiError::invalid(format!(
            "{name} in {} must be a regular file, not a link or directory",
            bundle.display()
        )));
    }
    if meta.len() > limit {
        return Err(ApiError::invalid(format!(
            "{name} is {} bytes (limit {limit})",
            meta.len()
        )));
    }
    Ok(path)
}

pub fn read_app(bundle: &Path) -> Result<AppInfo, ApiError> {
    let plist_path = bundle_file(bundle, "Info.plist", 1 << 20)?;
    let bytes = std::fs::read(&plist_path).map_err(ApiError::internal)?;
    let info = crate::plist::parse(&bytes)
        .map_err(|e| ApiError::invalid(format!("{}: {e}", plist_path.display())))?;
    let bundle_id = info
        .str("CFBundleIdentifier")
        .ok_or_else(|| ApiError::invalid("Info.plist has no CFBundleIdentifier"))?
        .to_string();
    if bundle_id.is_empty()
        || !bundle_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(ApiError::invalid(format!(
            "bad CFBundleIdentifier {bundle_id:?}"
        )));
    }
    let exe_name = info
        .str("CFBundleExecutable")
        .ok_or_else(|| ApiError::invalid("Info.plist has no CFBundleExecutable"))?;
    if exe_name.is_empty() || exe_name.contains('/') || exe_name.starts_with('.') {
        return Err(ApiError::invalid(
            "CFBundleExecutable must be a plain file name",
        ));
    }
    let executable = bundle_file(bundle, exe_name, 4 << 30)?;
    let mut head = [0u8; 8];
    {
        use std::io::Read;
        let mut f = std::fs::File::open(&executable).map_err(ApiError::internal)?;
        let n = f.read(&mut head).map_err(ApiError::internal)?;
        if n < 8 {
            return Err(ApiError::invalid(format!(
                "{} is not a Mach-O executable",
                executable.display()
            )));
        }
    }
    let head = head.to_vec();
    match head.get(..4) {
        Some([0xcf, 0xfa, 0xed, 0xfe]) => {
            if head.get(4..8) != Some(&[0x0c, 0, 0, 0x01]) {
                return Err(ApiError::invalid(
                    "the app executable is not arm64 (Sable runs arm64 simulator builds)",
                ));
            }
        }
        Some([0xca, 0xfe, 0xba, 0xbe]) => {
            return Err(ApiError::not_supported(
                "universal (fat) executables are not supported yet: build for arm64 only (ARCHS=arm64)",
            ));
        }
        _ => {
            return Err(ApiError::invalid(format!(
                "{} is not a Mach-O executable",
                executable.display()
            )));
        }
    }
    Ok(AppInfo {
        name: info
            .str("CFBundleDisplayName")
            .or(info.str("CFBundleName"))
            .unwrap_or(exe_name)
            .to_string(),
        bundle_id,
        executable,
        path: bundle.to_path_buf(),
        info,
    })
}

/// What the sable-profile runtime needs from Info.plist: a scene manifest naming
/// the scene delegate (the only launch path its UIKit subset implements).
pub fn profile_problem(info: &Json) -> Option<String> {
    let delegate = info
        .get("UIApplicationSceneManifest")
        .and_then(|m| m.get("UISceneConfigurations"))
        .and_then(|c| c.get("UIWindowSceneSessionRoleApplication"))
        .and_then(|r| r.as_array().first().cloned())
        .and_then(|first| first.str("UISceneDelegateClassName").map(str::to_string));
    match delegate {
        Some(_) => None,
        None => Some(
            "Info.plist has no UIApplicationSceneManifest naming a UISceneDelegateClassName; the sable-profile runtime launches only scene-based apps written against Sable's UIKit subset".into(),
        ),
    }
}

/// Install names of the dylibs a thin arm64 Mach-O links (LC_LOAD_DYLIB,
/// LC_LOAD_WEAK_DYLIB, LC_REEXPORT_DYLIB). Empty when it cannot be read.
pub fn linked_libraries(executable: &Path) -> Vec<String> {
    let Ok(data) = std::fs::read(executable) else {
        return Vec::new();
    };
    let u32at = |at: usize| {
        data.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    if u32at(0) != Some(0xfeed_facf) {
        return Vec::new();
    }
    let (Some(ncmds), Some(size)) = (u32at(16), u32at(20)) else {
        return Vec::new();
    };
    let end = (32 + size as usize).min(data.len());
    let mut at = 32;
    let mut out = Vec::new();
    for _ in 0..ncmds.min(4096) {
        let (Some(cmd), Some(len)) = (u32at(at), u32at(at + 4)) else {
            break;
        };
        let len = len as usize;
        if len < 8 || at + len > end {
            break;
        }
        if matches!(cmd, 0xc | 0x8000_0018 | 0x8000_001f)
            && let Some(off) = u32at(at + 8)
            && let Some(bytes) = data.get(at + off as usize..at + len)
        {
            let name = bytes.split(|b| *b == 0).next().unwrap_or(&[]);
            out.push(String::from_utf8_lossy(name).into_owned());
        }
        at += len;
    }
    out
}

fn real_runtime_advice() -> &'static str {
    if crate::store::sim_backend_available() {
        "This host (Linux arm64) can run Apple's runtime: copy the iOS runtime from a Mac (the .simruntime, its RuntimeRoot, or an Xcode .xip), then `sable runtime import PATH --agent DYLIB --device-type DIR --accept-apple-license`, `sable device create ios --type 'iPhone 17 Pro' --runtime 'iOS 27.2'` and `sable run APP -d ios`. Unmodified UIKit and SwiftUI apps render and take input there: `sable docs real-apps`."
    } else {
        "Apple's runtime runs only on Linux arm64 hosts, so on this host only Sable's UIKit subset is available."
    }
}

/// Why the sable-profile runtime cannot launch `app`, and what to do: the
/// most basic problem first (not a UI app at all, then no scene manifest).
pub fn profile_diagnosis(app: &AppInfo) -> Option<(String, String)> {
    let libs = linked_libraries(&app.executable);
    let links = |needle: &str| libs.iter().any(|l| l.contains(needle));
    let exe = app
        .executable
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("?");
    if !links("UIKit") && !links("SwiftUI") {
        let linked = if libs.is_empty() {
            "nothing".to_string()
        } else {
            libs.join(", ")
        };
        return Some((
            format!(
                "its executable {exe} (CFBundleExecutable) links neither UIKit nor SwiftUI (it links {linked}), so it is not an iOS UI app"
            ),
            format!(
                "check that this bundle is your app's simulator build and that CFBundleExecutable names the app's executable; `sable inspect {}` shows what the file is",
                app.executable.display()
            ),
        ));
    }
    let problem = profile_problem(&app.info)?;
    let hint = if links("SwiftUI") || links("libswift") {
        format!(
            "It is a Swift app, which Sable's UIKit subset cannot run. {}",
            real_runtime_advice()
        )
    } else {
        format!(
            "If it was written against Sable's UIKit subset, add a scene manifest (`sable docs firstframe`). Otherwise it needs Apple's iOS runtime. {}",
            real_runtime_advice()
        )
    };
    Some((problem, hint))
}

fn app_json(a: &AppInfo) -> Json {
    Json::obj()
        .set("bundle_id", a.bundle_id.as_str())
        .set("name", a.name.as_str())
        .set("version", a.info.str("CFBundleShortVersionString"))
        .set("path", a.path.display().to_string())
}

fn find_app_dir(dir: &Path) -> Option<PathBuf> {
    let scan = |d: &Path| -> Option<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.extension().is_some_and(|e| e == "app"))
            .collect();
        v.sort();
        v.into_iter().next()
    };
    scan(&dir.join("Payload")).or_else(|| scan(dir))
}

impl Daemon {
    pub fn new(paths: Paths, token: Option<String>) -> Result<Daemon, String> {
        paths.ensure()?;
        let mut devices = BTreeMap::new();
        for entry in std::fs::read_dir(paths.devices())
            .map_err(|e| e.to_string())?
            .flatten()
        {
            if let Ok(record) = store::read_json(&entry.path().join("device.json"))
                && let Some(id) = record.str("id").map(str::to_string)
            {
                let device = Device {
                    record,
                    booted: false,
                    app: None,
                    launches: 0,
                };
                devices.insert(id, device);
            }
        }
        Ok(Daemon {
            paths,
            token,
            addr: Mutex::new(String::new()),
            devices: Mutex::new(devices),
        })
    }

    fn runtime_kind(&self, record: &Json) -> String {
        let id = record.str("runtime").unwrap_or(PROFILE_RUNTIME);
        if id == PROFILE_RUNTIME {
            "profile".into()
        } else {
            "ios-simulator".into()
        }
    }

    fn device_runtime(&self, record: &Json) -> Option<Json> {
        runtime::get(
            &self.paths,
            record.str("runtime").unwrap_or(PROFILE_RUNTIME),
        )
    }

    /// This device's capabilities (its runtime's kind, and whether it has the agent).
    fn caps_for(&self, record: &Json) -> Json {
        let kind = self.runtime_kind(record);
        let agent = kind == "ios-simulator"
            && self
                .device_runtime(record)
                .is_some_and(|r| r.str("agent").is_some());
        capabilities(&kind, agent)
    }

    /// This device's screen in points and its render scale.
    pub fn screen_of(&self, record: &Json) -> Screen {
        let spec = self.spec_of(record);
        let scale = record
            .num("scale")
            .map(|v| v.clamp(1.0, 3.0))
            .unwrap_or(spec.scale) as u32;
        Screen {
            width: spec.width,
            height: spec.height,
            scale,
        }
    }

    /// This device's type, if it has one.
    fn type_of(&self, record: &Json) -> Option<crate::devicetype::DeviceType> {
        let name = record.str("device_type").map(str::to_string).or_else(|| {
            self.device_runtime(record)?
                .str("default_device_type")
                .map(str::to_string)
        })?;
        crate::devicetype::find(&self.paths, &name)
    }

    /// What this device looks like (screen, corners, cutout), for its frame.
    pub fn spec_of(&self, record: &Json) -> crate::frame::DeviceSpec {
        if self.runtime_kind(record) == "profile" {
            return crate::frame::DeviceSpec::generic(
                "Sable profile",
                PROFILE_WIDTH as f64,
                PROFILE_HEIGHT as f64,
                40.0,
            );
        }
        match self.type_of(record) {
            Some(t) => t.spec,
            None => {
                // a runtime imported before device types: its recorded screen
                let rt = self
                    .device_runtime(record)
                    .and_then(|r| r.get("screen").cloned())
                    .unwrap_or_else(Json::obj);
                let s = rt.num("scale").unwrap_or(3.0).max(1.0);
                let mut d = crate::frame::DeviceSpec::generic(
                    "iPhone",
                    rt.num("width_px").unwrap_or(1206.0) / s,
                    rt.num("height_px").unwrap_or(2622.0) / s,
                    62.0,
                );
                d.scale = s;
                d.cutout = crate::frame::Cutout::DynamicIsland;
                d
            }
        }
    }

    fn device_json(&self, d: &Device) -> Json {
        let kind = self.runtime_kind(&d.record);
        let mut j = d.record.clone();
        j = j
            .set("state", if d.booted { "booted" } else { "shutdown" })
            .set("backend", kind.as_str())
            .set("screen", self.screen_of(&d.record).json())
            .set("device", self.spec_of(&d.record).json())
            .set(
                "runtime_name",
                self.device_runtime(&d.record)
                    .map(|r| runtime::display_name(&r)),
            )
            .set("capabilities", self.caps_for(&d.record));
        if kind != "profile" {
            j = j.set(
                "keyboard_mode",
                d.record.str("keyboard_mode").unwrap_or("software"),
            );
        }
        if let Some(app) = &d.app {
            let exited = app.exited();
            j = j.set(
                "app",
                Json::obj()
                    .set("bundle_id", app.bundle_id.as_str())
                    .set("pid", app.app_pid())
                    .set("running", exited.is_none())
                    .set("exit", exited)
                    .set("frames", app.frames())
                    .set("warning", app.warning.lock().unwrap().clone())
                    .set("log", app.log.display().to_string()),
            );
        }
        j
    }

    /// Resolve a device by id or name. With no selector: the only booted
    /// device, else the only device.
    pub fn resolve(&self, sel: Option<&str>) -> Result<String, ApiError> {
        let devices = self.devices.lock().unwrap();
        match sel.filter(|s| !s.is_empty()) {
            Some(s) => devices
                .iter()
                .find(|(id, d)| id.as_str() == s || d.record.str("name") == Some(s))
                .map(|(id, _)| id.clone())
                .ok_or_else(|| ApiError::not_found(format!("no device {s:?} (sable device ls)"))),
            None => {
                let booted: Vec<&String> = devices
                    .iter()
                    .filter(|(_, d)| d.booted)
                    .map(|(id, _)| id)
                    .collect();
                let all: Vec<&String> = devices.keys().collect();
                let pick = if booted.len() == 1 { booted } else { all };
                match pick.as_slice() {
                    [one] => Ok((*one).clone()),
                    [] => Err(ApiError::not_found("no devices yet").hint(
                        "start one: `sable demo` or `sable run My.app` (MCP: start_phone, then install_app and launch_app)",
                    )),
                    many => {
                        let names: Vec<&str> = many
                            .iter()
                            .filter_map(|id| devices.get(*id).and_then(|d| d.record.str("name")))
                            .collect();
                        Err(ApiError::invalid("several devices exist: say which one").hint(format!(
                            "pass --device NAME (MCP: the phone argument); devices: {}",
                            names.join(", ")
                        )))
                    }
                }
            }
        }
    }

    pub fn list_devices(&self) -> Json {
        let devices = self.devices.lock().unwrap();
        Json::Arr(devices.values().map(|d| self.device_json(d)).collect())
    }

    pub fn get_device(&self, id: &str) -> Result<Json, ApiError> {
        let devices = self.devices.lock().unwrap();
        let d = devices
            .get(id)
            .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
        Ok(self.device_json(d))
    }

    pub fn create_device(
        &self,
        name: Option<&str>,
        runtime_id: Option<&str>,
        engine: Option<&str>,
    ) -> Result<Json, ApiError> {
        self.create_device_typed(name, runtime_id, engine, None)
    }

    /// Create a device on a runtime (id, "iOS 27.2" or "27.2") with a device
    /// type ("iPhone 17 Pro"; default: the runtime's).
    pub fn create_device_typed(
        &self,
        name: Option<&str>,
        runtime_sel: Option<&str>,
        engine: Option<&str>,
        device_type: Option<&str>,
    ) -> Result<Json, ApiError> {
        let sel = runtime_sel.unwrap_or(PROFILE_RUNTIME);
        let rt = runtime::resolve_for(&self.paths, sel, device_type).ok_or_else(|| {
            let names: Vec<String> = runtime::list(&self.paths)
                .iter()
                .map(runtime::display_name)
                .collect();
            ApiError::not_found(format!("no runtime {sel:?}"))
                .hint(format!("runtimes: {}", names.join(", ")))
        })?;
        let runtime_id = rt.str("id").unwrap_or(PROFILE_RUNTIME).to_string();
        let runtime_id = runtime_id.as_str();
        let type_name = if rt.str("kind") == Some("profile") {
            if device_type.is_some() {
                return Err(ApiError::invalid(
                    "the sable-profile runtime has one fixed 390x844 screen; device types need an imported iOS runtime",
                ));
            }
            None
        } else {
            let want = device_type
                .or(rt.str("default_device_type"))
                .unwrap_or("iPhone 18 Pro");
            let t = crate::devicetype::find(&self.paths, want).ok_or_else(|| {
                ApiError::not_found(format!("no device type {want:?}")).hint("`sable devicetype ls` lists them; import more with `sable devicetype import DIR`")
            })?;
            let version = rt.str("version").unwrap_or("");
            if !crate::devicetype::supports(&t, version) {
                let ok: Vec<String> = crate::devicetype::list(&self.paths)
                    .into_iter()
                    .filter(|x| crate::devicetype::supports(x, version))
                    .map(|x| x.name)
                    .take(12)
                    .collect();
                return Err(
                    ApiError::invalid(format!("{} does not run iOS {version}", t.name))
                        .hint(format!("device types for iOS {version}: {}", ok.join(", "))),
                );
            }
            Some(t.name)
        };
        let engine = engine.unwrap_or(store::default_engine());
        if !store::ENGINES.contains(&engine) {
            return Err(ApiError::invalid("engine must be interp, jit or native"));
        }
        if rt.str("kind") == Some("profile") && !store::host_engines().contains(&engine) {
            return Err(ApiError::not_supported(format!(
                "engine {engine} does not run on {}/{} (available: {})",
                std::env::consts::OS,
                std::env::consts::ARCH,
                store::host_engines().join(", ")
            )));
        }
        let mut devices = self.devices.lock().unwrap();
        let id = store::random_hex(4);
        let name = match name {
            Some(n) => n.to_string(),
            None => {
                let mut i = devices.len() + 1;
                while devices
                    .values()
                    .any(|d| d.record.str("name") == Some(&format!("phone-{i}")))
                {
                    i += 1;
                }
                format!("phone-{i}")
            }
        };
        if name.is_empty() || name.len() > 64 || name.contains(['/', ' ']) {
            return Err(ApiError::invalid(
                "device names are 1-64 characters without spaces or slashes",
            ));
        }
        if devices
            .values()
            .any(|d| d.record.str("name") == Some(&name))
        {
            return Err(ApiError::conflict(format!("a device named {name} exists")));
        }
        let dir = self.paths.device(&id);
        for sub in ["apps", "data", "logs", "run"] {
            std::fs::create_dir_all(dir.join(sub)).map_err(ApiError::internal)?;
        }
        let record = Json::obj()
            .set("id", id.as_str())
            .set("name", name.as_str())
            .set("runtime", runtime_id)
            .set("device_type", type_name)
            .set("engine", engine)
            .set("created_at", store::now_unix());
        store::write_json(&dir.join("device.json"), &record).map_err(ApiError::internal)?;
        let d = Device {
            record,
            booted: false,
            app: None,
            launches: 0,
        };
        let j = self.device_json(&d);
        devices.insert(id, d);
        Ok(j)
    }

    /// The status bar a real-runtime phone shows, as `simctl status_bar
    /// override` sets the Simulator's: `time` ("9:41", the default, or "live"
    /// for the clock), `battery` (0-100), `charging`, `wifi` (bars 0-3) and
    /// `cellular` (the "no service" dots or "Carrier"); `clear` drops the
    /// overrides. Applied from the app's next launch.
    pub fn set_status_bar(&self, id: &str, b: &Json) -> Result<Json, ApiError> {
        let mut devices = self.devices.lock().unwrap();
        let d = devices
            .get_mut(id)
            .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
        let mut sb = if b.bool("clear") == Some(true) {
            Json::obj()
        } else {
            d.record
                .get("status_bar")
                .cloned()
                .unwrap_or_else(Json::obj)
        };
        if let Json::Obj(map) = b {
            for (k, v) in map {
                match (k.as_str(), v) {
                    ("clear", Json::Bool(_)) => {}
                    ("time", Json::Str(t))
                        if t == "live"
                            || (!t.is_empty()
                                && t.len() <= 16
                                && t.chars().all(|c| c.is_ascii_graphic() || c == ' ')) =>
                    {
                        sb = sb.set("time", t.as_str())
                    }
                    ("battery", Json::Num(n)) if (0.0..=100.0).contains(n) => {
                        sb = sb.set("battery", n.round())
                    }
                    ("wifi", Json::Num(n)) if (0.0..=3.0).contains(n) => {
                        sb = sb.set("wifi", n.round())
                    }
                    ("charging" | "cellular", Json::Bool(x)) => sb = sb.set(k, *x),
                    _ => {
                        return Err(ApiError::invalid(format!(
                            "status_bar: bad {k}: time is \"H:MM\" or \"live\", battery 0-100, wifi 0-3, charging and cellular true or false"
                        )));
                    }
                }
            }
        }
        d.record = d.record.clone().set("status_bar", sb);
        store::write_json(&self.paths.device(id).join("device.json"), &d.record)
            .map_err(ApiError::internal)?;
        Ok(self.device_json(d))
    }

    /// Render scale for a real-runtime device: 3 (the device's own, default)
    /// or 1 (points: about 6x less CPU per frame).
    pub fn set_device_scale(&self, id: &str, scale: f64) -> Result<Json, ApiError> {
        if !(scale == 1.0 || scale == 2.0 || scale == 3.0) {
            return Err(ApiError::invalid("scale must be 1, 2 or 3"));
        }
        let mut devices = self.devices.lock().unwrap();
        let d = devices
            .get_mut(id)
            .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
        if self.runtime_kind(&d.record) == "profile" && scale != 1.0 {
            return Err(ApiError::invalid(
                "the sable-profile screen is fixed at scale 1",
            ));
        }
        d.record = d.record.clone().set("scale", scale);
        store::write_json(&self.paths.device(id).join("device.json"), &d.record)
            .map_err(ApiError::internal)?;
        Ok(self.device_json(d))
    }

    /// Select the keyboard for subsequent launches on this phone.
    pub fn set_keyboard_mode(&self, id: &str, mode: &str) -> Result<Json, ApiError> {
        if !matches!(mode, "software" | "hardware") {
            return Err(ApiError::invalid(
                "keyboard mode must be software or hardware",
            ));
        }
        let mut devices = self.devices.lock().unwrap();
        let d = devices
            .get_mut(id)
            .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
        require(&self.caps_for(&d.record), "set_keyboard_mode")?;
        let record = d.record.clone().set("keyboard_mode", mode);
        store::write_json(&self.paths.device(id).join("device.json"), &record)
            .map_err(ApiError::internal)?;
        d.record = record;
        Ok(self.device_json(d))
    }

    pub fn boot(&self, id: &str) -> Result<Json, ApiError> {
        let mut devices = self.devices.lock().unwrap();
        let d = devices
            .get_mut(id)
            .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
        let rid = d
            .record
            .str("runtime")
            .unwrap_or(PROFILE_RUNTIME)
            .to_string();
        let rt = runtime::get(&self.paths, &rid)
            .ok_or_else(|| ApiError::not_found(format!("runtime {rid} is gone")))?;
        if rt.str("kind") != Some("profile") && !store::sim_backend_available() {
            return Err(ApiError::not_supported(
                "devices on an imported iOS runtime boot on Linux arm64 only (the real runtime runs natively there)",
            ));
        }
        runtime::check(&rt).map_err(|e| ApiError::new(409, "runtime_not_ready", e))?;
        d.booted = true;
        Ok(self.device_json(d))
    }

    pub fn shutdown(&self, id: &str) -> Result<Json, ApiError> {
        let app = {
            let mut devices = self.devices.lock().unwrap();
            let d = devices
                .get_mut(id)
                .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
            d.booted = false;
            d.app.take()
        };
        if let Some(app) = app {
            app.terminate(Duration::from_secs(2));
        }
        self.get_device(id)
    }

    pub fn delete_device(&self, id: &str) -> Result<Json, ApiError> {
        self.shutdown(id)?;
        self.devices.lock().unwrap().remove(id);
        std::fs::remove_dir_all(self.paths.device(id)).map_err(ApiError::internal)?;
        Ok(Json::obj().set("deleted", id))
    }

    fn device_kind(&self, id: &str) -> Result<(String, Json), ApiError> {
        let devices = self.devices.lock().unwrap();
        let d = devices
            .get(id)
            .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
        Ok((self.runtime_kind(&d.record), d.record.clone()))
    }

    pub fn install(&self, id: &str, source: &Path) -> Result<Json, ApiError> {
        self.device_kind(id)?;
        let work = self
            .paths
            .device(id)
            .join("run")
            .join(format!("install-{}", store::random_hex(4)));
        let result = self.install_inner(id, source, &work);
        let _ = std::fs::remove_dir_all(&work);
        result
    }

    fn install_inner(&self, id: &str, source: &Path, work: &Path) -> Result<Json, ApiError> {
        let meta = std::fs::metadata(source)
            .map_err(|e| ApiError::invalid(format!("{}: {e}", source.display())))?;
        let bundle = if meta.is_dir() {
            source.to_path_buf()
        } else {
            let file = std::fs::File::open(source).map_err(ApiError::internal)?;
            let mut magic = [0u8; 2];
            use std::os::unix::fs::FileExt;
            let _ = file.read_exact_at(&mut magic, 0);
            if &magic != b"PK" {
                return Err(ApiError::invalid(format!(
                    "{} is neither an .app directory nor a .zip/.ipa archive",
                    source.display()
                )));
            }
            std::fs::create_dir_all(work).map_err(ApiError::internal)?;
            crate::zip::extract_file(&file, work).map_err(ApiError::invalid)?;
            find_app_dir(work)
                .ok_or_else(|| ApiError::invalid("the archive holds no .app bundle"))?
        };
        let app = read_app(&bundle)?;
        let dest = self
            .paths
            .device(id)
            .join("apps")
            .join(format!("{}.app", app.bundle_id));
        if self.running_bundle(id).as_deref() == Some(app.bundle_id.as_str()) {
            self.terminate(id, None)?;
        }
        let _ = std::fs::remove_dir_all(&dest);
        store::copy_tree(&bundle, &dest, &|_| false).map_err(ApiError::internal)?;
        let installed = read_app(&dest)?;
        let mut out = app_json(&installed).set("installed", true);
        let (kind, record) = self.device_kind(id)?;
        if kind != "profile" && self.paths.zygote().is_some() {
            // build the app's fork-server template now, so its first launch is warm
            let dir = self.paths.device(id);
            let _ = self.sim_start(
                id,
                &record,
                &installed,
                &dir.join("run"),
                &dir.join("logs").join("prewarm.log"),
                0,
                true,
            );
        }
        if kind == "profile"
            && let Some((problem, hint)) = profile_diagnosis(&installed)
        {
            out = out.set(
                "warnings",
                vec![format!(
                    "launching it on this device will fail: {problem}. {hint}"
                )],
            );
        }
        Ok(out)
    }

    pub fn install_bytes(&self, id: &str, data: &[u8]) -> Result<Json, ApiError> {
        self.device_kind(id)?;
        let tmp = self
            .paths
            .device(id)
            .join("run")
            .join(format!("upload-{}.zip", store::random_hex(4)));
        std::fs::write(&tmp, data).map_err(ApiError::internal)?;
        let r = self.install(id, &tmp);
        let _ = std::fs::remove_file(&tmp);
        r
    }

    fn installed(&self, id: &str) -> Vec<AppInfo> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.paths.device(id).join("apps")) {
            for e in entries.flatten() {
                if let Ok(a) = read_app(&e.path()) {
                    out.push(a);
                }
            }
        }
        out.sort_by(|a, b| a.bundle_id.cmp(&b.bundle_id));
        out
    }

    /// Append a line to the device log (what `sable logs` shows).
    fn log_line(&self, id: &str, line: &str) {
        let path = self.paths.device(id).join("logs/app.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
    }

    pub fn list_apps(&self, id: &str) -> Result<Json, ApiError> {
        self.device_kind(id)?;
        let running = self.running_bundle(id);
        Ok(Json::Arr(
            self.installed(id)
                .iter()
                .map(|a| {
                    app_json(a).set("running", running.as_deref() == Some(a.bundle_id.as_str()))
                })
                .collect(),
        ))
    }

    fn find_installed(&self, id: &str, bundle: &str) -> Result<AppInfo, ApiError> {
        self.installed(id)
            .into_iter()
            .find(|a| a.bundle_id == bundle || a.name == bundle)
            .ok_or_else(|| {
                ApiError::not_found(format!(
                    "{bundle} is not installed on this device (sable app ls)"
                ))
            })
    }

    pub fn uninstall(&self, id: &str, bundle: &str) -> Result<Json, ApiError> {
        let app = self.find_installed(id, bundle)?;
        if self.running_bundle(id).as_deref() == Some(app.bundle_id.as_str()) {
            self.terminate(id, None)?;
        }
        std::fs::remove_dir_all(&app.path).map_err(ApiError::internal)?;
        Ok(Json::obj().set("uninstalled", app.bundle_id))
    }

    pub fn running(&self, id: &str) -> Option<Arc<Instance>> {
        let devices = self.devices.lock().unwrap();
        devices.get(id)?.app.clone()
    }
    fn running_bundle(&self, id: &str) -> Option<String> {
        self.running(id)
            .filter(|a| a.exited().is_none())
            .map(|a| a.bundle_id.clone())
    }

    /// With the fork server, real-runtime apps run from one copy per build
    /// under `$SABLE_HOME/bundles/<hash>/` instead of each phone's own copy:
    /// the executable's path is part of a template's key (dyld binds the
    /// process to it), so phones running the same build share one template.
    /// A bundle is read-only to the app, like on iOS; its data container stays
    /// per phone. The hash covers every file's path and size and the bytes of
    /// the executable and Info.plist.
    fn shared_executable(&self, app: &AppInfo) -> PathBuf {
        if self.paths.zygote().is_none() {
            return app.executable.clone();
        }
        let Ok(rel) = app.executable.strip_prefix(&app.path) else {
            return app.executable.clone();
        };
        let mut h: u64 = 0xcbf29ce484222325;
        let mut eat = |b: &[u8]| {
            for x in b {
                h = (h ^ *x as u64).wrapping_mul(0x100000001b3);
            }
        };
        let mut files = vec![];
        let mut stack = vec![app.path.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => stack.push(p),
                    Ok(_) => files.push(p),
                    Err(_) => {}
                }
            }
        }
        files.sort();
        for f in &files {
            eat(f
                .strip_prefix(&app.path)
                .unwrap_or(f)
                .as_os_str()
                .as_encoded_bytes());
            eat(&std::fs::metadata(f).map_or(0, |m| m.len()).to_le_bytes());
        }
        for f in [app.executable.clone(), app.path.join("Info.plist")] {
            eat(&std::fs::read(&f).unwrap_or_default());
        }
        let name = app
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        let dir = self.paths.home.join("bundles").join(format!("{h:016x}"));
        let shared = dir.join(&name);
        if !shared.is_dir() {
            let tmp = dir.with_extension(format!("tmp-{}", store::random_hex(4)));
            if store::copy_tree(&app.path, &tmp.join(&name), &|_| false).is_err()
                || std::fs::create_dir_all(dir.parent().unwrap_or(&dir)).is_err()
                || std::fs::rename(&tmp, &dir).is_err()
            {
                let _ = std::fs::remove_dir_all(&tmp);
                if !shared.is_dir() {
                    return app.executable.clone();
                }
            }
        }
        shared.join(rel)
    }

    /// Start a real-runtime app on this device, or with `prewarm` only build
    /// its fork-server template (the same settings, so the same template).
    #[allow(clippy::too_many_arguments)]
    fn sim_start(
        &self,
        id: &str,
        record: &Json,
        app: &AppInfo,
        run_dir: &Path,
        log: &Path,
        seq: u64,
        prewarm: bool,
    ) -> Result<Option<Arc<Instance>>, ApiError> {
        let dir = self.paths.device(id);
        let engine_bin = store::engine_bin();
        let executable = self.shared_executable(app);
        let rid = record.str("runtime").unwrap_or("");
        let rt =
            runtime::get(&self.paths, rid).ok_or_else(|| ApiError::not_found("runtime gone"))?;
        runtime::check(&rt).map_err(|e| ApiError::new(409, "runtime_not_ready", e))?;
        let rdir = self.paths.runtimes().join(rid);
        let screen = self.screen_of(record);
        let agent_path = rt.str("agent").map(PathBuf::from);
        let dtype = self.type_of(record);
        let device_type = dtype
            .as_ref()
            .map(|t| t.dir.clone())
            .or_else(|| rt.str("device_type").map(PathBuf::from));
        let mut type_env: Vec<(String, String)> = dtype
            .as_ref()
            .map(|t| {
                crate::devicetype::agent_env(t)
                    .into_iter()
                    .flat_map(|(k, v)| {
                        [(format!("SIMCTL_CHILD_{k}"), v.clone()), (k.to_string(), v)]
                    })
                    .collect()
            })
            .unwrap_or_default();
        type_env.push((
            "SIMCTL_CHILD_SABLE_KEYBOARD".into(),
            record.str("keyboard_mode").unwrap_or("software").into(),
        ));
        type_env.extend(status_bar_env(record));
        let ring_path = ring_path(id, seq, run_dir);
        let agent = agent_path.as_deref().map(|a| instance::AgentSetup {
            agent: a,
            device_type: device_type.as_deref(),
            run_dir,
            ring_path: ring_path.clone(),
            width_px: screen.width_px(),
            height_px: screen.height_px(),
            scale: screen.scale,
        });
        let zygote = self.paths.zygote();
        // what a template may write besides each launch's own files: every
        // phone's data and run directories, and this daemon's frame rings. Not
        // all of SABLE_HOME: a template runs the app's initializers, and
        // SABLE_HOME holds the token, the runtimes and every installed app.
        let launch_root = PathBuf::from(format!(
            "{}:{}",
            self.paths.devices().display(),
            ring_root().display()
        ));
        let launch = instance::SimLaunch {
            engine_bin: &engine_bin,
            root: Path::new(rt.str("root").unwrap_or("")),
            host_libs: Path::new(rt.str("host_libs").unwrap_or("")),
            dyld_cache: rt
                .str("dyld_cache")
                .filter(|d| !d.is_empty())
                .map(Path::new),
            cache: &rdir.join("cache"),
            home: &dir.join("data"),
            executable: &executable,
            log,
            env: type_env,
            agent,
            zygote: zygote.as_deref(),
            launch_root: Some(&launch_root),
        };
        if prewarm {
            Instance::prewarm_sim(launch);
            return Ok(None);
        }
        Instance::launch_sim(&app.bundle_id, launch)
            .map(Some)
            .map_err(ApiError::internal)
    }

    pub fn launch(&self, id: &str, bundle: &str) -> Result<Json, ApiError> {
        let (kind, record) = self.device_kind(id)?;
        require(&self.caps_for(&record), "launch")?;
        let app = self.find_installed(id, bundle)?;
        if kind == "profile"
            && let Some((problem, hint)) = profile_diagnosis(&app)
        {
            let message = format!(
                "{} cannot launch on the sable-profile runtime: {problem}. Nothing was started, and the app stays installed (remove it with `sable app uninstall {}`, MCP uninstall_app)",
                app.bundle_id, app.bundle_id
            );
            self.log_line(
                id,
                &format!("[sabled] launch {} refused: {problem}", app.bundle_id),
            );
            return Err(ApiError::app_failed(message).hint(hint));
        }
        if !self
            .devices
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|d| d.booted)
        {
            self.boot(id)?;
        }
        // One foreground app per device: launching replaces the current one.
        if let Some(old) = self
            .devices
            .lock()
            .unwrap()
            .get_mut(id)
            .and_then(|d| d.app.take())
        {
            old.replace();
        }
        let dir = self.paths.device(id);
        let seq = {
            let mut devices = self.devices.lock().unwrap();
            let d = devices
                .get_mut(id)
                .ok_or_else(|| ApiError::not_found("device vanished"))?;
            d.launches += 1;
            d.launches
        };
        let run_dir = dir.join("run").join(format!("{seq}"));
        let _ = std::fs::remove_dir_all(&run_dir);
        std::fs::create_dir_all(&run_dir).map_err(ApiError::internal)?;
        let log = dir.join("logs").join("app.log");
        let engine_bin = store::engine_bin();
        let inst = if kind == "profile" {
            let providers = store::profile_dir().ok_or_else(|| {
                ApiError::new(409, "runtime_not_ready", "profile providers not found")
            })?;
            let plist = run_dir.join("Info.bplist");
            let raw = std::fs::read(app.path.join("Info.plist")).map_err(ApiError::internal)?;
            let bin = if raw.starts_with(b"bplist00") {
                raw
            } else {
                crate::plist::write_binary(&app.info)
            };
            std::fs::write(&plist, bin).map_err(ApiError::internal)?;
            let ring_path = ring_path(id, seq, &run_dir);
            let budget = std::env::var("SABLE_BUDGET")
                .ok()
                .and_then(|b| b.parse().ok())
                .unwrap_or(1_000_000_000_000_000u64);
            Instance::launch_profile(
                &app.bundle_id,
                instance::ProfileLaunch {
                    engine_bin: &engine_bin,
                    engine: record.str("engine").unwrap_or(store::default_engine()),
                    executable: &app.executable,
                    info_bplist: &plist,
                    providers: &providers,
                    run_dir: &run_dir,
                    ring_path,
                    log: &log,
                    budget,
                },
            )
            .map_err(ApiError::internal)?
        } else {
            self.sim_start(id, &record, &app, &run_dir, &log, seq, false)?
                .expect("a launch, not a prewarm")
        };
        {
            let mut devices = self.devices.lock().unwrap();
            if let Some(d) = devices.get_mut(id) {
                d.app = Some(Arc::clone(&inst));
            }
        }
        let frames = if kind == "profile" {
            inst.wait_frames(1, LAUNCH_TIMEOUT)
        } else if inst.has_frames() {
            // The real runtime. A runtime imported before the patch index
            // existed has its first launch scan the shared cache instead.
            inst.wait_frames(1, Duration::from_secs(180))
        } else {
            std::thread::sleep(Duration::from_millis(500));
            0
        };
        if let Some(status) = inst.exited() {
            let mut err = ApiError::app_failed(format!(
                "{} exited during launch ({status}).\n{}",
                app.bundle_id,
                instance::log_diagnosis(&log)
            ))
            .hint(REAL_APP_FAILED_HINT);
            if let Some((symbol, framework)) = instance::missing_symbol(&log, &app.path) {
                // an API newer than this runtime: the app's deployment target, not Sable
                let ios = runtime::get(&self.paths, record.str("runtime").unwrap_or(""))
                    .and_then(|rt| rt.str("version").map(str::to_string))
                    .unwrap_or_else(|| "this version".into());
                let min = app.info.str("MinimumOSVersion").unwrap_or("unknown");
                err = err.hint(format!(
                    "{} calls {symbol} in {framework}, which iOS {ios} does not have: the app needs a newer iOS than this phone's runtime (its MinimumOSVersion is {min}, below what it really uses). This is the app's build, not Sable: run it on a phone with a newer runtime (`sable device create --runtime 'iOS 27.2'`, `sable runtime ls`), or build it for iOS {ios} (deployment target, `if #available` around the newer API)",
                    app.bundle_id
                ));
            }
            if kind == "profile" {
                err = err.hint(format!(
                    "the lines above are the engine's reason: usually the app uses UIKit beyond Sable's subset. {} (The app stays installed: `sable app uninstall {}`, MCP uninstall_app.)",
                    real_runtime_advice(),
                    app.bundle_id
                ));
            }
            return Err(err);
        }
        let mut out = Json::obj()
            .set("bundle_id", app.bundle_id.as_str())
            .set("pid", inst.app_pid())
            .set("backend", inst.backend)
            .set("frames", frames)
            .set("log", log.display().to_string());
        if kind == "profile" && frames == 0 {
            out = out.set(
                "warning",
                "the app is running but has not presented a frame within 30 s",
            );
        }
        if kind != "profile" && !inst.has_frames() {
            out = out.set("note", RENDER_GAP);
        } else if kind != "profile" && frames == 0 {
            out = out.set(
                "warning",
                "the app is running but has not presented a frame within 180 s: read `sable logs`",
            );
        }
        Ok(out)
    }

    pub fn terminate(&self, id: &str, bundle: Option<&str>) -> Result<Json, ApiError> {
        let app = {
            let mut devices = self.devices.lock().unwrap();
            let d = devices
                .get_mut(id)
                .ok_or_else(|| ApiError::not_found(format!("no device {id}")))?;
            match (&d.app, bundle) {
                (Some(a), Some(b)) if a.bundle_id != b => {
                    return Err(ApiError::not_found(format!(
                        "{b} is not running (running: {})",
                        a.bundle_id
                    )));
                }
                (None, _) => return Err(ApiError::not_found("no app is running on this device")),
                _ => d.app.take().unwrap(),
            }
        };
        app.terminate(Duration::from_secs(2));
        Ok(Json::obj()
            .set("terminated", app.bundle_id.as_str())
            .set("exit", app.exited()))
    }

    /// The running app that accepts input / renders, after capability checks.
    fn live(&self, id: &str, op: &str) -> Result<Arc<Instance>, ApiError> {
        let (_, record) = self.device_kind(id)?;
        require(&self.caps_for(&record), op)?;
        let app = self.running(id).ok_or_else(|| {
            ApiError::new(
                409,
                "no_app",
                "no app is running on this device: launch one first",
            )
        })?;
        if let Some(status) = app.exited() {
            let hint = if status.contains("stopped") {
                "launch it again: `sable app launch BUNDLE_ID` (MCP: launch_app)"
            } else {
                "it exited on its own: read `sable logs` (MCP: get_logs) first, because relaunching an app that failed fails the same way"
            };
            return Err(ApiError::new(
                409,
                "no_app",
                format!("{} is not running ({status})", app.bundle_id),
            )
            .hint(hint));
        }
        Ok(app)
    }

    pub fn screenshot(&self, id: &str) -> Result<Frame, ApiError> {
        let app = self.live(id, "screenshot")?;
        if app.frames() == 0 {
            app.wait_frames(1, INPUT_TIMEOUT);
        }
        app.latest_frame()
            .map_err(|e| ApiError::new(409, "no_frame", e))
    }

    fn check_point(&self, id: &str, x: f64, y: f64) -> Result<(), ApiError> {
        let (_, record) = self.device_kind(id)?;
        let mut sc = self.screen_of(&record);
        // turned to landscape: points are the turned screen's
        if self
            .running(id)
            .is_some_and(|a| matches!(a.frame_orientation(), Some(3 | 4)))
        {
            std::mem::swap(&mut sc.width, &mut sc.height);
        }
        if !(x.is_finite()
            && y.is_finite()
            && x >= 0.0
            && y >= 0.0
            && x < sc.width
            && y < sc.height)
        {
            return Err(ApiError::invalid(format!(
                "point ({x}, {y}) is off screen: x in [0, {}), y in [0, {}) points",
                sc.width, sc.height
            )));
        }
        Ok(())
    }

    fn round3(v: f64) -> Json {
        Json::Num((v * 1000.0).round() / 1000.0)
    }

    fn touch(phase: &str, x: f64, y: f64) -> String {
        // Three decimals keep the line within the engine's strict 256-byte limit.
        format!(
            "{{\"type\":\"touch\",\"phase\":\"{phase}\",\"x\":{},\"y\":{}}}",
            Self::round3(x),
            Self::round3(y)
        )
    }

    fn touches(phase: &str, points: &[(f64, f64)]) -> String {
        let pts: Vec<String> = points
            .iter()
            .map(|(x, y)| format!("[{},{}]", Self::round3(*x), Self::round3(*y)))
            .collect();
        format!(
            "{{\"type\":\"touch\",\"phase\":\"{phase}\",\"touches\":[{}]}}",
            pts.join(",")
        )
    }

    /// Deliver input lines (each followed by its pause) and wait for the frames
    /// they cause. The profile presents once per event; the real runtime
    /// presents when pixels change, so there the call waits until the screen
    /// has been still for 0.4 s (at most 5 s).
    fn input(&self, app: &Instance, lines: Vec<(String, Duration)>) -> Result<Json, ApiError> {
        self.input_with(app, lines, true, None)
    }

    fn input_with(
        &self,
        app: &Instance,
        lines: Vec<(String, Duration)>,
        settle: bool,
        orientation: Option<(u32, &str)>,
    ) -> Result<Json, ApiError> {
        let before = app.frames();
        let (cpu0, t0) = (app.cpu_seconds(), std::time::Instant::now());
        let mut first = None;
        let real = app.backend != "profile";
        let mut receipt = None;
        for (i, (line, pause)) in lines.iter().enumerate() {
            let (seq, id) = app
                .send_event(line, real && settle && i + 1 == lines.len())
                .map_err(|e| ApiError::new(409, "no_app", e))?;
            receipt = id;
            first.get_or_insert(seq);
            if !pause.is_zero() {
                std::thread::sleep(*pause);
            }
        }
        let deadline = std::time::Instant::now() + INPUT_TIMEOUT;
        let confirmed = receipt.is_some_and(|id| app.wait_input_complete(id, INPUT_TIMEOUT));
        let delivery_timeout = receipt.is_some() && !confirmed;
        let (after, settled) = if delivery_timeout {
            (app.frames(), false)
        } else if !settle {
            // only the first frame after touch-down
            (app.wait_frames(before + 1, Duration::from_secs(2)), false)
        } else if app.backend == "profile" {
            let expected = before + lines.len() as u64;
            let after = app.wait_frames(expected, INPUT_TIMEOUT);
            (after, after >= expected)
        } else {
            // Text input redraws in bursts with pauses (the field, then the
            // label it updates), so key events wait for a longer quiet spell.
            let keys = lines.iter().any(|(l, _)| l.contains("\"key\""));
            let quiet = Duration::from_millis(if keys { 900 } else { 400 });
            let deadline =
                std::time::Instant::now() + Duration::from_secs(if keys { 8 } else { 5 });
            let mut seen = app.frames();
            loop {
                let n = app.wait_frames(seen + 1, quiet);
                if n == seen || app.exited().is_some() {
                    break (n, confirmed);
                }
                seen = n;
                if std::time::Instant::now() > deadline {
                    break (n, false);
                }
            }
        };
        // Busy without drawing: the app's main thread may be stuck. Some work
        // is slow but finishes (the first focus of a text field loads the
        // keyboard machinery), so give it 3 s more before warning.
        let busy_since = |c0: Option<f64>, t: std::time::Instant| match (c0, app.cpu_seconds()) {
            (Some(a), Some(b)) => (b - a) / t.elapsed().as_secs_f64().max(0.05),
            _ => 0.0,
        };
        let mut busy = busy_since(cpu0, t0);
        let mut after = after;
        if settle
            && receipt.is_none()
            && app.backend != "profile"
            && after == before
            && busy > 0.8
            && app.exited().is_none()
        {
            let (c1, t1) = (app.cpu_seconds(), std::time::Instant::now());
            let n = app.wait_frames(before + 1, Duration::from_secs(3));
            if n > before {
                // it drew after all: let it settle as above
                let mut seen = n;
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    let m = app.wait_frames(seen + 1, Duration::from_millis(400));
                    if m == seen || std::time::Instant::now() > deadline || app.exited().is_some() {
                        break;
                    }
                    seen = m;
                }
                after = seen;
            } else {
                busy = busy_since(c1, t1);
            }
        }
        if let Some((target, name)) = orientation {
            loop {
                after = app.frames();
                if app.exited().is_some() {
                    break;
                }
                if !delivery_timeout && app.frame_orientation() == Some(target) {
                    break;
                }
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(ApiError::new(504, "orientation_timeout", format!(
                        "the app did not confirm a {name} frame before the deadline (last frame {after})"
                    )).hint("Check the current screenshot and app logs. The submitted rotation may still finish."));
                }
                app.wait_frames(after + 1, left);
            }
        }
        if let Some(status) = app.exited() {
            return Err(ApiError::app_failed(format!(
                "the app exited while handling input ({status}).\n{}",
                instance::log_diagnosis(&app.log)
            ))
            .hint(if app.backend == "profile" {
                "read `sable logs` (MCP: get_logs) for the whole log"
            } else {
                REAL_APP_FAILED_HINT
            }));
        }
        use std::sync::atomic::Ordering::Relaxed;
        if let Some((service, reason)) = app.service_refused_since(t0) {
            return Err(ApiError::not_supported(format!("{service}: {reason}")));
        }
        let quiet = if real && !delivery_timeout && after == before {
            app.quiet_actions.fetch_add(1, Relaxed) + 1
        } else {
            app.quiet_actions.store(0, Relaxed);
            0
        };
        let relaunch = format!(
            "Relaunch the app (`sable app launch {}`, MCP launch_app) to recover; `sable logs` shows what it last did.",
            app.bundle_id
        );
        let warning = if delivery_timeout {
            Some("Input was queued, but the app did not confirm handling it before the deadline. It can still take effect.".into())
        } else if real && settle && receipt.is_none() {
            Some(
                "This runtime agent cannot confirm input delivery. Check the returned frame."
                    .into(),
            )
        } else if quiet == 0 || (confirmed && !lines.iter().any(|(l, _)| l.contains("\"key\""))) {
            None
        } else if busy > 0.8 {
            Some(format!(
                "the app presented no new frame while using {:.0}% of a CPU core: its main thread looks stuck (input is delivered but not drawn). This is a known engine problem, most often after typing and then swiping. {relaunch}",
                busy * 100.0
            ))
        } else if quiet >= 3 {
            Some(format!(
                "the app has drawn nothing for the last {quiet} actions while idle: it has probably stopped (its main thread is waiting, not working; a known engine problem, most often right after a text field starts editing). {relaunch}"
            ))
        } else if lines.iter().any(|(l, _)| l.contains("\"key\"")) {
            Some(format!(
                "the app drew nothing after these key presses: no text field has focus (tap one first), or the app has stopped drawing. If a tap on a field also draws nothing: {relaunch}"
            ))
        } else {
            None
        };
        if after > before {
            *app.warning.lock().unwrap() = None;
        } else if busy > 0.8 || quiet >= 3 {
            *app.warning.lock().unwrap() = warning.clone();
        }
        // touch-down (the first event) to the next presented frame
        let latency = app
            .arrived_after(before)
            .filter(|t| *t >= t0)
            .map(|t| ((t - t0).as_secs_f64() * 1e4).round() / 10.0);
        let mut result = Json::obj()
            .set("events", lines.len())
            .set("frame", after)
            .set("frames_presented", after - before)
            .set("settled", settled)
            .set("latency_ms", latency)
            .set("warning", warning);
        if app.bench_tap_response
            && !settle
            && let Some(seq) = first
        {
            let mark = Json::obj().set("sequence", seq).set("before_frame", before);
            let mark = match app.wait_tap_response(seq, before, t0) {
                Ok((frame, elapsed)) => mark
                    .set("frame", frame)
                    .set("latency_ms", elapsed.as_secs_f64() * 1000.0),
                Err(reason) => mark.set("missing", reason),
            };
            result = result.set("tap_response", mark);
        }
        Ok(result)
    }

    pub fn tap(&self, id: &str, x: f64, y: f64) -> Result<Json, ApiError> {
        self.tap_with(id, x, y, true)
    }

    /// A tap. `settle: false` returns at the first frame after touch-down
    /// (with `latency_ms`) instead of waiting for the screen to be still,
    /// which an animating app never is.
    pub fn tap_with(&self, id: &str, x: f64, y: f64, settle: bool) -> Result<Json, ApiError> {
        let app = self.live(id, "tap")?;
        self.check_point(id, x, y)?;
        // A finger stays down briefly, as a real tap does (UIKit highlights on touch-down).
        let hold = if app.backend == "profile" {
            Duration::ZERO
        } else {
            Duration::from_millis(60)
        };
        self.input_with(
            &app,
            vec![
                (Self::touch("began", x, y), hold),
                (Self::touch("ended", x, y), Duration::ZERO),
            ],
            settle,
            None,
        )
    }

    pub fn long_press(&self, id: &str, x: f64, y: f64, ms: u64) -> Result<Json, ApiError> {
        let app = self.live(id, "long_press")?;
        self.check_point(id, x, y)?;
        if ms > 10_000 {
            return Err(ApiError::invalid("duration_ms must be at most 10000"));
        }
        self.input(
            &app,
            vec![
                (Self::touch("began", x, y), Duration::from_millis(ms)),
                (Self::touch("ended", x, y), Duration::ZERO),
            ],
        )
    }

    /// One finger from (x1, y1) to (x2, y2) over `ms`, moves at 60 Hz, then a
    /// short hold before lifting (see SWIPE_NOTE).
    pub fn swipe(
        &self,
        id: &str,
        from: (f64, f64),
        to: (f64, f64),
        ms: u64,
    ) -> Result<Json, ApiError> {
        let app = self.live(id, "swipe")?;
        self.check_point(id, from.0, from.1)?;
        self.check_point(id, to.0, to.1)?;
        if !(50..=10_000).contains(&ms) {
            return Err(ApiError::invalid("duration_ms must be 50..10000"));
        }
        let steps = ((ms as f64) / 1000.0 * 60.0).ceil().max(2.0) as u64;
        let step = Duration::from_millis(ms / steps);
        let mut lines = vec![(Self::touch("began", from.0, from.1), step)];
        for i in 1..=steps {
            // ease out: the finger slows to a stop
            let u = i as f64 / steps as f64;
            let t = 1.0 - (1.0 - u).powi(3);
            lines.push((
                Self::touch(
                    "moved",
                    from.0 + (to.0 - from.0) * t,
                    from.1 + (to.1 - from.1) * t,
                ),
                step,
            ));
        }
        // ...and rests before lifting, with the sub-point jitter of a resting
        // finger, so the velocity UIKit samples is near zero (no fling).
        for k in 0..10 {
            let j = if k % 2 == 0 { 0.05 } else { -0.05 };
            lines.push((
                Self::touch("moved", to.0, (to.1 + j).max(0.0)),
                Duration::from_millis(16),
            ));
        }
        lines.push((Self::touch("ended", to.0, to.1), Duration::ZERO));
        self.input(&app, lines)
    }

    /// Two fingers on a horizontal line through (x, y), from 100 points apart
    /// to 100 * scale points apart, over `ms`.
    pub fn pinch(&self, id: &str, x: f64, y: f64, scale: f64, ms: u64) -> Result<Json, ApiError> {
        let app = self.live(id, "pinch")?;
        self.check_point(id, x, y)?;
        if !(scale.is_finite() && (0.1..=10.0).contains(&scale)) {
            return Err(ApiError::invalid("scale must be 0.1..10"));
        }
        if !(50..=10_000).contains(&ms) {
            return Err(ApiError::invalid("duration_ms must be 50..10000"));
        }
        let (_, record) = self.device_kind(id)?;
        let w = self.screen_of(&record).width;
        let at = |d: f64| -> [(f64, f64); 2] {
            [((x - d / 2.0).max(0.0), y), ((x + d / 2.0).min(w - 0.5), y)]
        };
        let (d0, d1) = (100.0, 100.0 * scale);
        let steps = ((ms as f64) / 1000.0 * 60.0).ceil().max(2.0) as u64;
        let step = Duration::from_millis(ms / steps);
        let mut lines = vec![(Self::touches("began", &at(d0)), step)];
        for i in 1..=steps {
            let d = d0 + (d1 - d0) * i as f64 / steps as f64;
            let pause = if i == steps {
                Duration::from_millis(100)
            } else {
                step
            };
            lines.push((Self::touches("moved", &at(d)), pause));
        }
        lines.push((Self::touches("ended", &at(d1)), Duration::ZERO));
        self.input(&app, lines)
    }

    fn key_line(usage: u32, down: bool) -> String {
        format!("{{\"type\":\"key\",\"usage\":{usage},\"down\":{down}}}")
    }

    fn key_press(usage: u32, shift: bool) -> Vec<(String, Duration)> {
        let gap = Duration::from_millis(12);
        let mut v = Vec::new();
        if shift {
            v.push((Self::key_line(0xE1, true), gap));
        }
        v.push((Self::key_line(usage, true), gap));
        v.push((Self::key_line(usage, false), gap));
        if shift {
            v.push((Self::key_line(0xE1, false), gap));
        }
        v
    }

    /// Type ASCII text as US-keyboard key presses.
    pub fn type_text(&self, id: &str, text: &str) -> Result<Json, ApiError> {
        let app = self.live(id, "type_text")?;
        if text.is_empty() || text.len() > 2000 {
            return Err(ApiError::invalid("text must be 1..2000 characters"));
        }
        let mut lines = Vec::new();
        let mut bad = Vec::new();
        for c in text.chars() {
            match crate::keys::usage_for_char(c) {
                Some((usage, shift)) => lines.extend(Self::key_press(usage, shift)),
                None => bad.push(c),
            }
        }
        if !bad.is_empty() {
            return Err(ApiError::invalid(format!(
                "type_text types ASCII on a US keyboard layout; cannot type {bad:?}"
            ))
            .hint(
                "send those characters another way, or type only printable ASCII, tab and newline",
            ));
        }
        self.input(&app, lines)
            .map(|j| j.set("characters", text.chars().count()))
    }

    /// Press a named key (return, delete, escape, tab, space, arrows) or a single character.
    pub fn press_key(&self, id: &str, key: &str) -> Result<Json, ApiError> {
        let app = self.live(id, "press_key")?;
        let (usage, shift) = crate::keys::usage_for_name(key).ok_or_else(|| {
            ApiError::invalid(format!("unknown key {key:?}")).hint(format!(
                "keys: {} or one ASCII character",
                crate::keys::NAMES.join(", ")
            ))
        })?;
        self.input(&app, Self::key_press(usage, shift))
    }

    pub fn press_button(&self, id: &str, button: &str) -> Result<Json, ApiError> {
        let app = self.live(id, "press_button")?;
        match button {
            "home" | "lock" => {}
            "volume_up" | "volume_down" => {
                return Err(ApiError::not_supported(
                    "press_button: volume buttons are not supported: there is no system volume service under Sable",
                ));
            }
            _ => {
                return Err(ApiError::invalid(format!("unknown button {button:?}"))
                    .hint("buttons: home, lock"));
            }
        }
        let line = |down: bool| {
            (
                format!("{{\"type\":\"button\",\"button\":\"{button}\",\"down\":{down}}}"),
                Duration::from_millis(80),
            )
        };
        self.input(&app, vec![line(true), line(false)])
    }

    pub fn rotate(&self, id: &str, orientation: &str) -> Result<Json, ApiError> {
        let app = self.live(id, "rotate")?;
        if !matches!(
            orientation,
            "portrait" | "portrait_upside_down" | "landscape_left" | "landscape_right"
        ) {
            return Err(ApiError::invalid(
                "orientation must be portrait, portrait_upside_down, landscape_left or landscape_right",
            ));
        }
        let line = format!("{{\"type\":\"orientation\",\"orientation\":\"{orientation}\"}}");
        let target = match orientation {
            "portrait" => 1,
            "portrait_upside_down" => 2,
            "landscape_left" => 3,
            _ => 4,
        };
        self.input_with(
            &app,
            vec![(line, Duration::ZERO)],
            true,
            Some((target, orientation)),
        )
    }

    /// A phone of this device type and runtime, if one exists (booted first).
    pub fn find_device(
        &self,
        device_type: Option<&str>,
        runtime_sel: Option<&str>,
    ) -> Option<String> {
        let rt = runtime_sel
            .and_then(|r| runtime::resolve_for(&self.paths, r, device_type))
            .and_then(|r| r.str("id").map(str::to_string));
        if runtime_sel.is_some() && rt.is_none() {
            return None;
        }
        let devices = self.devices.lock().unwrap();
        let mut matches: Vec<(&String, &Device)> = devices
            .iter()
            .filter(|(_, d)| {
                rt.as_deref()
                    .is_none_or(|r| d.record.str("runtime") == Some(r))
            })
            .filter(|(_, d)| {
                device_type.is_none_or(|t| {
                    let have = d.record.str("device_type").map(str::to_string).or_else(|| {
                        self.device_runtime(&d.record)
                            .and_then(|r| r.str("default_device_type").map(str::to_string))
                    });
                    have.is_some_and(|h| h.eq_ignore_ascii_case(t))
                })
            })
            .collect();
        matches.sort_by_key(|(_, d)| !d.booted);
        matches.first().map(|(id, _)| (*id).clone())
    }

    /// The device-frame spec for a device.
    pub fn spec_for(&self, id: &str) -> Result<crate::frame::DeviceSpec, ApiError> {
        let (_, record) = self.device_kind(id)?;
        Ok(self.spec_of(&record))
    }

    /// One raw touch event (the viewer's mouse): {"phase", "x", "y"} or
    /// {"phase", "touches": [[x, y], ...]}. Moves and several fingers need
    /// the swipe/pinch capability.
    pub fn raw_touch(&self, id: &str, b: &Json) -> Result<Json, ApiError> {
        let phase = b.str("phase").unwrap_or("");
        if !matches!(phase, "began" | "moved" | "ended" | "cancelled") {
            return Err(ApiError::invalid(
                "phase must be began, moved, ended or cancelled",
            ));
        }
        let points: Vec<(f64, f64)> = match (b.get("touches"), b.num("x"), b.num("y")) {
            (Some(t), _, _) => t
                .as_array()
                .iter()
                .filter_map(|p| {
                    Some((
                        p.as_array().first()?.as_f64()?,
                        p.as_array().get(1)?.as_f64()?,
                    ))
                })
                .collect(),
            (None, Some(x), Some(y)) => vec![(x, y)],
            _ => return Err(ApiError::invalid("send x and y, or touches: [[x, y], ...]")),
        };
        if points.is_empty() || points.len() > 5 {
            return Err(ApiError::invalid("1 to 5 touches"));
        }
        let op = if points.len() > 1 {
            "pinch"
        } else if phase == "moved" {
            "swipe"
        } else {
            "tap"
        };
        let app = self.live(id, op)?;
        for &(x, y) in &points {
            self.check_point(id, x, y)?;
        }
        let line = if points.len() == 1 {
            Self::touch(phase, points[0].0, points[0].1)
        } else {
            Self::touches(phase, &points)
        };
        app.send_event(&line, false)
            .map_err(|e| ApiError::new(409, "no_app", e))?;
        Ok(Json::obj().set("sent", phase))
    }

    /// Fail with not_supported when this device's runtime cannot do `op`.
    pub fn require_op(&self, id: &str, op: &str) -> Result<(), ApiError> {
        let (_, record) = self.device_kind(id)?;
        require(&self.caps_for(&record), op)
    }

    /// Operations the API defines but this device's runtime cannot do yet.
    pub fn unsupported(&self, id: &str, op: &str) -> Result<Json, ApiError> {
        let (_, record) = self.device_kind(id)?;
        require(&self.caps_for(&record), op)?;
        Err(ApiError::internal(format!(
            "{op} is marked supported but has no implementation"
        )))
    }

    /// The device log: from the most recent launch (or all of it), newest
    /// `tail` lines. The engine's exit counters are labelled.
    /// The log since the latest launch (or every launch with `all`), last
    /// `tail` lines. Repeated engine "unimplemented" lines are left out
    /// unless `verbose`, with a count.
    pub fn logs(
        &self,
        id: &str,
        tail: usize,
        all: bool,
        verbose: bool,
    ) -> Result<String, ApiError> {
        self.device_kind(id)?;
        let path = self.paths.device(id).join("logs/app.log");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<&str> = text.lines().collect();
        if !all
            && let Some(start) = lines
                .iter()
                .rposition(|l| l.starts_with("[sabled] launch "))
        {
            lines.drain(..start);
        }
        let before = lines.len();
        if !verbose {
            lines.retain(|l| !instance::is_engine_noise(l));
        }
        let hidden = before - lines.len();
        let mut shown: Vec<String> = lines[lines.len().saturating_sub(tail)..]
            .iter()
            .map(|l| {
                if l.starts_with("instructions=") && l.contains(" syscalls=") {
                    format!("[engine] guest finished: {l}")
                } else {
                    l.to_string()
                }
            })
            .collect();
        if hidden > 0 {
            shown.push(format!(
                "[sabled] {hidden} engine \"unimplemented\" lines hidden (calls the runtime does not have yet; usually harmless): `sable logs --verbose` shows them"
            ));
        }
        Ok(shown.join("\n"))
    }

    /// `sable run`: make sure a device exists and is booted, install, launch.
    pub fn run(
        &self,
        path: &Path,
        device: Option<&str>,
        engine: Option<&str>,
    ) -> Result<Json, ApiError> {
        self.run_on(path, device, engine, None, None)
    }

    /// `sable run` with a device type and runtime: reuse a matching phone or make one.
    pub fn run_on(
        &self,
        path: &Path,
        device: Option<&str>,
        engine: Option<&str>,
        device_type: Option<&str>,
        runtime_sel: Option<&str>,
    ) -> Result<Json, ApiError> {
        let typed = device_type.is_some() || runtime_sel.is_some();
        let make = |name: Option<&str>| -> Result<String, ApiError> {
            Ok(self
                .create_device_typed(name, runtime_sel, engine, device_type)?
                .str("id")
                .unwrap_or("")
                .to_string())
        };
        let id = match device {
            Some(sel) => match self.resolve(Some(sel)) {
                Ok(id) => id,
                Err(e) if e.code == "not_found" => make(Some(sel))?,
                Err(e) => return Err(e),
            },
            None if typed => match self.find_device(device_type, runtime_sel) {
                Some(id) => id,
                None => make(None)?,
            },
            None => match self.resolve(None) {
                Ok(id) => id,
                Err(e) if e.code == "not_found" => make(None)?,
                Err(e) => return Err(e),
            },
        };
        self.boot(&id)?;
        let installed = self.install(&id, path)?;
        let bundle = installed.str("bundle_id").unwrap_or("").to_string();
        let launched = self.launch(&id, &bundle)?;
        Ok(Json::obj()
            .set("device", self.get_device(&id)?)
            .set("app", installed)
            .set("launch", launched))
    }

    pub fn shutdown_all(&self) {
        let apps: Vec<Arc<Instance>> = {
            let mut devices = self.devices.lock().unwrap();
            devices.values_mut().filter_map(|d| d.app.take()).collect()
        };
        for a in apps {
            a.terminate(Duration::from_secs(2));
        }
    }

    pub fn info(&self) -> Json {
        Json::obj()
            .set("name", "sabled")
            .set("version", store::VERSION)
            .set("home", self.paths.home.display().to_string())
            .set("addr", self.addr.lock().unwrap().as_str())
            .set("host", store::host_json())
            .set("engine_bin", store::engine_bin().display().to_string())
            .set(
                "profile_providers",
                store::profile_dir().map(|p| p.display().to_string()),
            )
            .set(
                "examples",
                store::examples_dir().map(|p| p.display().to_string()),
            )
            .set("sim_backend", store::sim_backend_available())
            .set("auth", self.token.is_some())
            .set(
                "backends",
                Json::obj()
                    .set("profile", capabilities("profile", false))
                    .set("ios-simulator", capabilities("ios-simulator", true))
                    .set(
                        "ios-simulator-without-agent",
                        capabilities("ios-simulator", false),
                    ),
            )
    }
}

// ------------------------------------------------------------------ images

pub fn encode(
    frame: &Frame,
    format: &str,
    quality: u8,
) -> Result<(Vec<u8>, &'static str), ApiError> {
    // Screenshots are in points, the coordinates the input calls take.
    let points = codec::downscale_bgra(&frame.bgra, frame.width, frame.height, frame.scale);
    let (w, h) = (frame.width / frame.scale, frame.height / frame.scale);
    match format {
        "png" => Ok((codec::png_from_bgra(&points, w, h), "image/png")),
        "jpeg" | "jpg" => Ok((codec::jpeg_from_bgra(&points, w, h, quality), "image/jpeg")),
        "raw" | "bgra" => Ok((points, "application/octet-stream")),
        _ => Err(
            ApiError::invalid(format!("format must be png, jpeg or raw, not {format:?}"))
                .hint("png is exact; jpeg is smaller; raw is BGRA8 bytes, 4 per pixel, row by row"),
        ),
    }
}

/// How an image of the screen should look: inside the device frame or bare,
/// with touch circles or not, at `k` pixels per point.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    pub frame: bool,
    pub touches: bool,
    pub k: f64,
    /// Background behind a framed JPEG (which has no transparency), RGB.
    pub bg: [u8; 3],
}

impl Look {
    /// From `frame=1&touches=1&scale=K` (query) or `{"frame":true,...}` (body).
    pub fn parse(req: Option<&Request>, body: Option<&Json>) -> Result<Look, ApiError> {
        let flag = |k: &str| {
            body.and_then(|b| b.bool(k)).unwrap_or(false)
                || req.is_some_and(|r| matches!(r.q(k), Some("1" | "true")))
        };
        let k = body
            .and_then(|b| b.num("scale"))
            .or_else(|| req.and_then(|r| r.q("scale")).and_then(|v| v.parse().ok()))
            .unwrap_or(1.0);
        if !(0.25..=3.0).contains(&k) {
            return Err(ApiError::invalid(
                "scale (image pixels per point) must be 0.25..3",
            ));
        }
        let bg = body
            .and_then(|b| b.str("bg"))
            .or_else(|| req.and_then(|r| r.q("bg")))
            .and_then(|h| {
                let h = h.trim_start_matches('#');
                (h.len() == 6)
                    .then(|| u32::from_str_radix(h, 16).ok())
                    .flatten()
            })
            .map(|v| [(v >> 16) as u8, (v >> 8) as u8, v as u8])
            .unwrap_or([0x16, 0x16, 0x1a]);
        Ok(Look {
            frame: flag("frame"),
            touches: flag("touches"),
            k,
            bg,
        })
    }
    fn plain(&self) -> bool {
        !self.frame && !self.touches && self.k == 1.0
    }
}

/// A rendered image and where the screen sits in it (pixels).
pub struct Picture {
    pub bgra: Vec<u8>,
    pub w: usize,
    pub h: usize,
    pub screen: (f64, f64, f64, f64),
}

/// Render the screen as `look` asks: framed or bare, touches or not.
pub fn render(
    spec: &crate::frame::DeviceSpec,
    frame: &Frame,
    look: Look,
    touches: &[crate::frame::Touch],
) -> Picture {
    let touches = if look.touches { touches } else { &[] };
    // A landscape frame (the app upright, the device turned left or right) is
    // turned back to the device's own portrait for the device drawing, and the
    // drawing is turned with it: the island and home indicator sit where they
    // are on the turned device.
    let turned = matches!(frame.orientation, 3 | 4)
        && frame.width > frame.height
        && spec.width < spec.height;
    if look.frame && turned {
        let left = frame.orientation == 3; // turned left: the device's top is on the left
        let (px, pw, ph) = crate::frame::rotate_bgra(&frame.bgra, frame.width, frame.height, left);
        let (w_pt, h_pt) = (
            frame.width as f64 / frame.scale as f64,
            frame.height as f64 / frame.scale as f64,
        );
        let ts: Vec<crate::frame::Touch> = touches
            .iter()
            .map(|t| {
                let (x, y) = if left {
                    (h_pt - t.y, t.x)
                } else {
                    (t.y, w_pt - t.x)
                };
                crate::frame::Touch {
                    x,
                    y,
                    alpha: t.alpha,
                }
            })
            .collect();
        let (bgra, cw, ch, l) = crate::frame::compose(spec, &px, pw, ph, &ts, look.k);
        let (bgra, w, h) = crate::frame::rotate_bgra(&bgra, cw, ch, !left);
        let (sx, sy, sw, sh) = (
            l.screen_x * look.k,
            l.screen_y * look.k,
            spec.width * look.k,
            spec.height * look.k,
        );
        let screen = if left {
            (sy, cw as f64 - (sx + sw), sh, sw)
        } else {
            (ch as f64 - (sy + sh), sx, sh, sw)
        };
        return Picture { bgra, w, h, screen };
    }
    if look.frame {
        let (bgra, w, h, l) = crate::frame::compose(
            spec,
            &frame.bgra,
            frame.width,
            frame.height,
            touches,
            look.k,
        );
        return Picture {
            bgra,
            w,
            h,
            screen: (
                l.screen_x * look.k,
                l.screen_y * look.k,
                spec.width * look.k,
                spec.height * look.k,
            ),
        };
    }
    let (pw, ph) = (
        frame.width as f64 / frame.scale as f64,
        frame.height as f64 / frame.scale as f64,
    );
    let mut c = crate::frame::Canvas::new(pw, ph, look.k);
    c.image(
        &frame.bgra,
        frame.width,
        frame.height,
        crate::frame::RRect(0.0, 0.0, pw, ph, 0.0),
    );
    crate::frame::draw_touches(&mut c, touches, 0.0, 0.0);
    Picture {
        w: c.w,
        h: c.h,
        bgra: c.px,
        screen: (0.0, 0.0, pw * look.k, ph * look.k),
    }
}

/// Encode a screenshot: the plain case keeps the exact points image.
pub fn encode_look(
    spec: &crate::frame::DeviceSpec,
    frame: &Frame,
    look: Look,
    touches: &[crate::frame::Touch],
    format: &str,
    quality: u8,
) -> Result<(Vec<u8>, &'static str, Picture), ApiError> {
    if look.plain() {
        let (bytes, mime) = encode(frame, format, quality)?;
        let (w, h) = (frame.width / frame.scale, frame.height / frame.scale);
        return Ok((
            bytes,
            mime,
            Picture {
                bgra: Vec::new(),
                w,
                h,
                screen: (0.0, 0.0, w as f64, h as f64),
            },
        ));
    }
    let p = render(spec, frame, look, touches);
    let (bytes, mime) = match format {
        "png" => (codec::png_from_bgra(&p.bgra, p.w, p.h), "image/png"),
        "jpeg" | "jpg" => {
            // JPEG has no alpha: flatten the (premultiplied) image onto bg
            let mut flat = p.bgra.clone();
            for px in flat.as_chunks_mut::<4>().0 {
                let a = 255 - px[3] as u32;
                for (c, bgc) in [(0usize, look.bg[2]), (1, look.bg[1]), (2, look.bg[0])] {
                    px[c] = (px[c] as u32 + bgc as u32 * a / 255).min(255) as u8;
                }
                px[3] = 255;
            }
            (
                codec::jpeg_from_bgra(&flat, p.w, p.h, quality),
                "image/jpeg",
            )
        }
        _ => {
            return Err(ApiError::invalid(
                "framed or touch screenshots are png or jpeg",
            ));
        }
    };
    Ok((bytes, mime, p))
}

pub fn frame_meta(frame: &Frame) -> Json {
    Json::obj()
        .set("frame", frame.number)
        .set("width", frame.width / frame.scale)
        .set("height", frame.height / frame.scale)
        .set("scale", 1)
        .set("pixel_scale", frame.scale)
        .set("units", "points")
}

// ------------------------------------------------------------------ server

pub struct ServeOptions {
    pub listen: String,
    pub token: Option<String>,
    /// Serve plain HTTP on a non-loopback address (`--insecure-plain-http`).
    pub insecure_plain_http: bool,
}

/// sabled speaks plain HTTP, so off loopback the token and every request
/// would cross the network readable. Refuse such a bind unless the operator
/// says, by name, that they accept it.
pub fn plain_http_policy(listen: &str, insecure: bool) -> Result<(), ApiError> {
    if insecure || is_loopback(listen) {
        return Ok(());
    }
    Err(ApiError::new(
        1,
        "insecure_bind",
        format!(
            "refusing to serve plain HTTP on {listen}: the bearer token and every request would cross the network unencrypted"
        ),
    )
    .hint(
        "listen on 127.0.0.1 and reach it remotely through the TLS front (the Docker image runs one on :7480; docs/deploy.md) \
         or an SSH tunnel (ssh -L 7480:127.0.0.1:7480 HOST). Only on a network you trust: --insecure-plain-http",
    ))
}

/// Connections served at once; more get 503 instead of a thread each.
const MAX_CONNECTIONS: usize = 256;

/// Does `listen` bind only loopback? Resolves names (`localhost:7480`).
pub fn is_loopback(listen: &str) -> bool {
    use std::net::ToSocketAddrs;
    match listen.to_socket_addrs() {
        Ok(addrs) => {
            let addrs: Vec<_> = addrs.collect();
            !addrs.is_empty() && addrs.iter().all(|a| a.ip().is_loopback())
        }
        Err(_) => false,
    }
}

/// Pick the bearer token. Loopback needs none. Any other bind needs one: from
/// --token/SABLE_TOKEN (at least 16 characters), or `--token generate`, which
/// writes a random one to $SABLE_HOME/token. Without one the bind is refused.
pub fn choose_token(
    paths: &Paths,
    listen: &str,
    given: Option<String>,
) -> Result<Option<String>, String> {
    // SABLE_TOKEN wins over `--token generate` (the container's default).
    let env = std::env::var("SABLE_TOKEN").ok().filter(|t| !t.is_empty());
    let given = match given {
        Some(g) if g == "generate" && env.is_some() => env,
        None => env,
        g => g,
    }
    .filter(|t| !t.is_empty());
    let token = match given.as_deref() {
        Some("generate") => {
            let path = paths.token_file();
            let t = match std::fs::read_to_string(&path) {
                Ok(t) if t.trim().len() >= 16 => t.trim().to_string(),
                _ => {
                    let t = store::try_random_hex(16)
                        .map_err(|e| format!("cannot generate a bearer token: {e}"))?;
                    std::fs::write(&path, &t).map_err(|e| format!("{}: {e}", path.display()))?;
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                    t
                }
            };
            eprintln!(
                "sabled: bearer token in {} (clients on this host read it from there)",
                path.display()
            );
            Some(t)
        }
        Some(t) => Some(t.to_string()),
        None => None,
    };
    if is_loopback(listen) {
        return Ok(token);
    }
    match token {
        None => Err(format!(
            "refusing to listen on {listen} without a bearer token: anyone who can reach it could run code on this host.\n\
             Set SABLE_TOKEN (16+ characters) or pass --token generate (writes one to {}), or listen on 127.0.0.1.",
            paths.token_file().display()
        )),
        Some(t) if t.len() < 16 => Err(format!(
            "the bearer token for {listen} is too short ({} characters): use 16 or more, or --token generate",
            t.len()
        )),
        Some(t) => Ok(Some(t)),
    }
}

pub fn serve(paths: Paths, o: ServeOptions) -> Result<(), ApiError> {
    plain_http_policy(&o.listen, o.insecure_plain_http)?;
    if o.insecure_plain_http && !is_loopback(&o.listen) {
        eprintln!(
            "sabled: WARNING: serving plain HTTP on {} (--insecure-plain-http): the bearer token crosses the network unencrypted",
            o.listen
        );
    }
    let fail = |e: String| ApiError::new(1, "daemon_not_started", e);
    paths.ensure().map_err(fail)?;
    let token = choose_token(&paths, &o.listen, o.token).map_err(fail)?;
    let listener = TcpListener::bind(&o.listen).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            format!(
                "listen {}: the address is in use. Is sabled already running? (`sable daemon status`; stop it with `sable daemon stop`, or pick another address with SABLE_ADDR)",
                o.listen
            )
        } else {
            format!("listen {}: {e}", o.listen)
        }
    })
    .map_err(fail)?;
    let local = listener
        .local_addr()
        .map_err(|e| fail(e.to_string()))?
        .to_string();
    let daemon = Arc::new(Daemon::new(paths.clone(), token).map_err(fail)?);
    *daemon.addr.lock().unwrap() = local.clone();
    store::write_json(
        &paths.state_file(),
        &Json::obj()
            .set("addr", local.as_str())
            .set("pid", std::process::id())
            .set("version", store::VERSION)
            .set("auth", daemon.token.is_some())
            .set("started_at", store::now_unix()),
    )
    .map_err(fail)?;
    eprintln!(
        "sabled {} listening on http://{local} (home {}){}",
        store::VERSION,
        paths.home.display(),
        if daemon.token.is_some() {
            "; bearer token required"
        } else {
            ""
        }
    );
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        use std::sync::atomic::Ordering;
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            let e = ApiError::new(503, "busy", "too many open connections")
                .hint("retry shortly; close idle streams");
            let _ = http::respond(
                &mut stream,
                503,
                "application/json",
                &[],
                e.json().to_string().as_bytes(),
            );
            continue;
        }
        let (d, active) = (Arc::clone(&daemon), Arc::clone(&active));
        std::thread::spawn(move || {
            handle(&d, stream);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

fn handle(d: &Arc<Daemon>, mut stream: TcpStream) {
    let spool = d.paths.home.join("spool");
    let req = match http::read_request(&stream, Some(&spool)) {
        Ok(r) => r,
        Err(e) => {
            let err = ApiError::new(e.status, "bad_request", e.message);
            let _ = http::respond(
                &mut stream,
                e.status,
                "application/json",
                &[],
                err.json().to_string().as_bytes(),
            );
            return;
        }
    };
    let _ = stream.set_read_timeout(None);
    let started = std::time::Instant::now();
    let result = match authorize(d, &req) {
        Ok(()) => route(d, &req, &mut stream),
        Err(e) => Err(e),
    };
    let status = match result {
        Ok(Some(Reply::Json(status, body))) => {
            let _ = http::respond(
                &mut stream,
                status,
                "application/json",
                &[],
                (body.pretty() + "\n").as_bytes(),
            );
            status
        }
        Ok(Some(Reply::Bytes(ct, body, headers))) => {
            let _ = http::respond(&mut stream, 200, ct, &headers, &body);
            200
        }
        Ok(None) => 200,
        Err(e) => {
            let _ = http::respond(
                &mut stream,
                e.status,
                "application/json",
                &[],
                (e.json().pretty() + "\n").as_bytes(),
            );
            e.status
        }
    };
    if std::env::var("SABLE_QUIET").is_err() {
        eprintln!(
            "{} {} {} {}ms",
            req.method,
            req.path,
            status,
            started.elapsed().as_millis()
        );
    }
    if req.method == "POST" && req.path == "/v1/shutdown" && status == 200 {
        d.shutdown_all();
        let _ = std::fs::remove_file(d.paths.state_file());
        std::process::exit(0);
    }
}

/// The cookie the browser viewer and dashboard carry the token in.
const SESSION_COOKIE: &str = "sable_token";

/// Requests that need no token: the health check and the two static pages
/// (they hold no data; they sign in, then call the API).
fn public(req: &Request) -> bool {
    req.method == "GET" && matches!(req.path.as_str(), "/v1/health" | "/" | "/dashboard")
}

/// Length-independent comparison of the whole value.
fn same_secret(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0u8, |a, (x, y)| a | (x ^ y))
            == 0
}

/// A cookie counts only for requests from the daemon's own pages: a browser
/// sends Origin on WebSocket upgrades and cross-origin calls, and it must name
/// the host the request went to (SameSite=Strict already keeps the cookie
/// off other sites' requests; this is the second lock).
fn same_origin(req: &Request) -> bool {
    let Some(origin) = req.header("origin") else {
        return true;
    };
    let host = req.header("host").unwrap_or("");
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    !host.is_empty() && rest == Some(host)
}

/// Who may call: with a token, a request that carries it as
/// `Authorization: Bearer` or (from a browser page) in the session cookie.
/// Never in the URL, where proxies, logs and history would keep it.
fn authorize(d: &Daemon, req: &Request) -> Result<(), ApiError> {
    let Some(token) = &d.token else {
        // A tokenless daemon trusts its host's loopback, not a proxy's clients.
        if req.forwarded() && !public(req) {
            return Err(ApiError::new(
                403,
                "forbidden",
                "this daemon has no bearer token, so it serves only its own host, and the request came through a proxy",
            )
            .hint("start sabled with --token generate or SABLE_TOKEN when a TLS front or another proxy forwards to it"));
        }
        return Ok(());
    };
    if public(req) {
        return Ok(());
    }
    let bearer = req
        .header("authorization")
        .and_then(|h| h.strip_prefix("Bearer "));
    let cookie = req.cookie(SESSION_COOKIE).filter(|_| same_origin(req));
    if bearer.or(cookie).is_some_and(|g| same_secret(g, token)) {
        return Ok(());
    }
    let hint = if req.q("token").is_some() {
        "the token is not accepted in the URL (it would end up in logs): send Authorization: Bearer $SABLE_TOKEN, or open the viewer at /#token=... to sign the browser in"
    } else {
        "send Authorization: Bearer $SABLE_TOKEN (on the daemon's host the CLI reads $SABLE_HOME/token); browsers sign in at /#token=..."
    };
    Err(ApiError::new(401, "unauthorized", "missing or wrong bearer token").hint(hint))
}

/// `POST /v1/session` (authorized by the Bearer header) puts the token in an
/// HttpOnly cookie for the viewer's own requests and WebSockets, which can't
/// set headers. `DELETE` signs the browser out.
fn session_cookie(value: &str, max_age: Option<u32>) -> String {
    let mut c = format!("{SESSION_COOKIE}={value}; Path=/; HttpOnly; Secure; SameSite=Strict");
    if let Some(a) = max_age {
        c.push_str(&format!("; Max-Age={a}"));
    }
    c
}

pub enum Reply {
    Json(u16, Json),
    Bytes(&'static str, Vec<u8>, Vec<(&'static str, String)>),
}

fn body_json(req: &Request) -> Result<Json, ApiError> {
    if req.body_file.is_some() {
        return Err(ApiError::new(
            413,
            "too_large",
            format!("JSON bodies are limited to {} bytes", http::limits::BODY),
        ));
    }
    if req.body.is_empty() {
        return Ok(Json::obj());
    }
    let text =
        std::str::from_utf8(&req.body).map_err(|_| ApiError::invalid("body is not UTF-8"))?;
    let v = Json::parse(text).map_err(ApiError::invalid)?;
    if !matches!(v, Json::Obj(_)) {
        return Err(ApiError::invalid("body must be a JSON object"));
    }
    Ok(v)
}

/// Requests that name a file on the daemon's host (install from a path,
/// runtime import, run) are accepted only from loopback peers: a remote client
/// uploads the bundle instead. SABLE_ALLOW_REMOTE_PATHS=1 lifts this.
pub fn local_paths(req: &Request) -> Result<(), ApiError> {
    if req.local_peer || std::env::var("SABLE_ALLOW_REMOTE_PATHS").as_deref() == Ok("1") {
        return Ok(());
    }
    Err(ApiError::new(403, "forbidden", "only clients on the daemon's own host may name paths on it")
        .hint("upload the app instead: POST /v1/devices/{d}/apps with a .zip or .ipa body (Content-Type: application/zip)"))
}

fn need_num(body: &Json, key: &str) -> Result<f64, ApiError> {
    body.num(key)
        .ok_or_else(|| ApiError::invalid(format!("{key} (number, points) is required")))
}

/// `?screenshot=1` or `"screenshot": true` adds a fresh screenshot to an action.
fn with_screenshot(
    d: &Daemon,
    id: &str,
    req: &Request,
    body: &Json,
    mut out: Json,
) -> Result<Json, ApiError> {
    let want = body.bool("screenshot").unwrap_or(false)
        || matches!(req.q("screenshot"), Some("1" | "true"));
    if want {
        let frame = d.screenshot(id)?;
        let format = body.str("format").or(req.q("format")).unwrap_or("png");
        let look = Look::parse(Some(req), Some(body))?;
        let spec = d.spec_for(id)?;
        let touches = d
            .running(id)
            .map(|a| a.recent_touches())
            .unwrap_or_default();
        let (bytes, mime, p) = encode_look(&spec, &frame, look, &touches, format, 80)?;
        out = out.set(
            "screenshot",
            frame_meta(&frame)
                .set("mime", mime)
                .set("image_width", p.w)
                .set("image_height", p.h)
                .set("data", codec::base64(&bytes)),
        );
    }
    Ok(out)
}

fn route(
    d: &Arc<Daemon>,
    req: &Request,
    stream: &mut TcpStream,
) -> Result<Option<Reply>, ApiError> {
    let segs: Vec<String> = req
        .path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(http::percent_decode)
        .collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    let m = req.method.as_str();
    let ok = |j: Json| Ok(Some(Reply::Json(200, j)));
    match (m, segs.as_slice()) {
        ("GET", []) => Ok(Some(Reply::Bytes(
            "text/html; charset=utf-8",
            VIEWER.as_bytes().to_vec(),
            vec![],
        ))),
        ("GET", ["v1", "health"]) => ok(Json::obj().set("ok", true).set("version", store::VERSION)),
        ("GET", ["v1", "info"]) => ok(d.info()),
        ("POST", ["v1", "shutdown"]) => ok(Json::obj().set("stopping", true)),
        ("POST", ["mcp"]) => {
            let text = std::str::from_utf8(&req.body)
                .map_err(|_| ApiError::invalid("body is not UTF-8"))?;
            match crate::mcp::handle_message(d, text) {
                Some(reply) => Ok(Some(Reply::Bytes(
                    "application/json",
                    reply.into_bytes(),
                    vec![],
                ))),
                None => {
                    let _ = http::respond(stream, 202, "application/json", &[], b"");
                    Ok(None)
                }
            }
        }
        ("GET", ["v1", "runtimes"]) => ok(Json::Arr(runtime::list(&d.paths))),
        ("GET", ["v1", "builds"]) => ok(crate::builds::list()),
        ("POST", ["v1", "builds"]) => {
            local_paths(req)?;
            let b = body_json(req)?;
            let job = crate::builds::start(d, &b)?;
            Ok(Some(Reply::Bytes(
                "application/json",
                job.to_string().into_bytes(),
                vec![],
            )))
        }
        ("GET", ["v1", "builds", id]) => ok(crate::builds::get(id)?.json()),
        ("GET", ["v1", "builds", id, "log"]) => {
            let job = crate::builds::get(id)?;
            if matches!(req.q("follow"), Some("1" | "true")) {
                crate::builds::follow(&job, stream);
                return Ok(None);
            }
            let (lines, _) = job.lines(0, Duration::ZERO);
            Ok(Some(Reply::Bytes(
                "text/plain; charset=utf-8",
                (lines.join("\n") + "\n").into_bytes(),
                vec![],
            )))
        }
        ("GET", ["v1", "session"]) => ok(Json::obj().set("signed_in", true)),
        ("POST", ["v1", "session"]) => Ok(Some(Reply::Bytes(
            "application/json",
            b"{\"signed_in\": true}\n".to_vec(),
            d.token
                .iter()
                .map(|t| ("Set-Cookie", session_cookie(t, None)))
                .collect(),
        ))),
        ("DELETE", ["v1", "session"]) => Ok(Some(Reply::Bytes(
            "application/json",
            b"{\"signed_in\": false}\n".to_vec(),
            vec![("Set-Cookie", session_cookie("", Some(0)))],
        ))),
        ("GET", ["dashboard"]) => Ok(Some(Reply::Bytes(
            "text/html; charset=utf-8",
            DASHBOARD.as_bytes().to_vec(),
            vec![],
        ))),
        ("GET", ["v1", "devicetypes"]) => ok(Json::Arr(
            crate::devicetype::list(&d.paths)
                .iter()
                .map(crate::devicetype::json)
                .collect(),
        )),
        ("POST", ["v1", "devicetypes", "import"]) => {
            local_paths(req)?;
            let b = body_json(req)?;
            let path = b
                .str("path")
                .ok_or_else(|| ApiError::invalid("path is required"))?;
            let names = crate::devicetype::import(&d.paths, Path::new(path))?;
            ok(Json::obj().set("imported", names))
        }
        ("GET", ["v1", "devicetypes", name, "frame.svg"]) => {
            let t = crate::devicetype::find(&d.paths, name)
                .ok_or_else(|| ApiError::not_found(format!("no device type {name:?}")))?;
            Ok(Some(Reply::Bytes(
                "image/svg+xml",
                crate::frame::svg(&t.spec, None).into_bytes(),
                vec![],
            )))
        }
        ("POST", ["v1", "runtimes", "import"]) => {
            local_paths(req)?;
            let b = body_json(req)?;
            let o = runtime::ImportOptions {
                path: PathBuf::from(
                    b.str("path")
                        .ok_or_else(|| ApiError::invalid("path is required"))?,
                ),
                reference: b.bool("reference").unwrap_or(false),
                host_libs: b.str("host_libs").map(PathBuf::from),
                dyld_cache: b.str("dyld_cache").map(PathBuf::from),
                accept_license: b.bool("accept_apple_license").unwrap_or(false),
                with_apps: b.bool("with_apps").unwrap_or(false),
                agent: b.str("agent").map(PathBuf::from),
                device_type: b.str("device_type").map(PathBuf::from),
            };
            ok(runtime::import(&d.paths, &o)?)
        }
        ("DELETE", ["v1", "runtimes", id]) => ok(runtime::remove(&d.paths, id)?),
        ("GET", ["v1", "devices"]) => ok(d.list_devices()),
        ("POST", ["v1", "devices"]) => {
            let b = body_json(req)?;
            let dev = d.create_device_typed(
                b.str("name"),
                b.str("runtime"),
                b.str("engine"),
                b.str("type").or(b.str("device_type")),
            )?;
            let dev = match b.num("scale") {
                Some(sc) => d.set_device_scale(dev.str("id").unwrap_or(""), sc)?,
                None => dev,
            };
            Ok(Some(Reply::Json(201, dev)))
        }
        ("POST", ["v1", "run"]) => {
            local_paths(req)?;
            let b = body_json(req)?;
            let path = b
                .str("path")
                .ok_or_else(|| ApiError::invalid("path is required"))?;
            ok(d.run_on(
                Path::new(path),
                b.str("device"),
                b.str("engine"),
                b.str("type"),
                b.str("runtime"),
            )?)
        }
        (_, ["v1", "devices", sel, rest @ ..]) => {
            let id = d.resolve(Some(sel))?;
            let id = id.as_str();
            match (m, rest) {
                ("GET", []) => ok(d.get_device(id)?),
                ("DELETE", []) => ok(d.delete_device(id)?),
                ("POST", ["keyboard"]) => {
                    let body = body_json(req)?;
                    let mode = body
                        .str("mode")
                        .ok_or_else(|| ApiError::invalid("mode is required"))?;
                    ok(d.set_keyboard_mode(id, mode)?)
                }
                ("POST", ["boot"]) => ok(d.boot(id)?),
                ("POST", ["status_bar"]) => ok(d.set_status_bar(id, &body_json(req)?)?),
                ("POST", ["shutdown"]) => ok(d.shutdown(id)?),
                ("GET", ["apps"]) => ok(d.list_apps(id)?),
                ("POST", ["apps"]) => {
                    let ct = req.header("content-type").unwrap_or("");
                    if let Some(file) = &req.body_file {
                        ok(d.install(id, file)?)
                    } else if ct.starts_with("application/json") || req.body.is_empty() {
                        local_paths(req)?;
                        let b = body_json(req)?;
                        let path = b.str("path").ok_or_else(|| {
                            ApiError::invalid("send {\"path\": \"/path/on/daemon/host/My.app\"} or upload a .zip/.ipa body")
                        })?;
                        ok(d.install(id, Path::new(path))?)
                    } else {
                        ok(d.install_bytes(id, &req.body)?)
                    }
                }
                ("DELETE", ["apps", bundle]) => ok(d.uninstall(id, bundle)?),
                ("POST", ["apps", bundle, "launch"]) => ok(d.launch(id, bundle)?),
                ("POST", ["apps", bundle, "terminate"]) => ok(d.terminate(id, Some(bundle))?),
                ("POST", ["terminate"]) => ok(d.terminate(id, None)?),
                ("POST", ["tap"]) => {
                    let b = body_json(req)?;
                    let settle = b.bool("settle").unwrap_or(true);
                    let out = d.tap_with(id, need_num(&b, "x")?, need_num(&b, "y")?, settle)?;
                    ok(with_screenshot(d, id, req, &b, out)?)
                }
                ("POST", ["long_press"]) => {
                    let b = body_json(req)?;
                    let ms = b.num("duration_ms").unwrap_or(800.0).max(0.0) as u64;
                    let out = d.long_press(id, need_num(&b, "x")?, need_num(&b, "y")?, ms)?;
                    ok(with_screenshot(d, id, req, &b, out)?)
                }
                ("POST", [op @ ("swipe" | "pinch" | "type" | "key" | "button" | "rotate")]) => {
                    // the capability first: an unsupported action is 501 whatever the body
                    let cap = match *op {
                        "type" => "type_text",
                        "key" => "press_key",
                        "button" => "press_button",
                        o => o,
                    };
                    d.require_op(id, cap)?;
                    let b = body_json(req)?;
                    let ms = |dflt: f64| b.num("duration_ms").unwrap_or(dflt).max(0.0) as u64;
                    let s = |k: &str| {
                        b.str(k)
                            .ok_or_else(|| ApiError::invalid(format!("{k} is required")))
                    };
                    let out = match *op {
                        "swipe" => d.swipe(
                            id,
                            (need_num(&b, "start_x")?, need_num(&b, "start_y")?),
                            (need_num(&b, "end_x")?, need_num(&b, "end_y")?),
                            ms(300.0),
                        )?,
                        "pinch" => d.pinch(
                            id,
                            need_num(&b, "x")?,
                            need_num(&b, "y")?,
                            need_num(&b, "scale")?,
                            ms(500.0),
                        )?,
                        "type" => d.type_text(id, s("text")?)?,
                        "key" => d.press_key(id, s("key")?)?,
                        "button" => d.press_button(id, s("button")?)?,
                        _ => d.rotate(id, s("orientation")?)?,
                    };
                    ok(with_screenshot(d, id, req, &b, out)?)
                }
                ("POST", ["open_url"]) => ok(d.unsupported(id, "open_url")?),
                ("GET", ["screenshot"]) => {
                    let frame = d.screenshot(id)?;
                    let look = Look::parse(Some(req), None)?;
                    let spec = d.spec_for(id)?;
                    let touches = d
                        .running(id)
                        .map(|a| a.recent_touches())
                        .unwrap_or_default();
                    let format = req.q("format").unwrap_or("png");
                    if format == "json" {
                        let (bytes, mime, p) =
                            encode_look(&spec, &frame, look, &touches, "png", 80)?;
                        return ok(frame_meta(&frame)
                            .set("mime", mime)
                            .set("image_width", p.w)
                            .set("image_height", p.h)
                            .set("data", codec::base64(&bytes)));
                    }
                    let quality = req.q("quality").and_then(|q| q.parse().ok()).unwrap_or(80);
                    let (bytes, mime, p) =
                        encode_look(&spec, &frame, look, &touches, format, quality)?;
                    let headers = vec![
                        ("X-Sable-Frame", frame.number.to_string()),
                        ("X-Sable-Width", (frame.width / frame.scale).to_string()),
                        ("X-Sable-Height", (frame.height / frame.scale).to_string()),
                        ("X-Sable-Units", "points".to_string()),
                        ("X-Sable-Image-Width", p.w.to_string()),
                        ("X-Sable-Image-Height", p.h.to_string()),
                        (
                            "X-Sable-Screen-Rect",
                            format!(
                                "{} {} {} {}",
                                p.screen.0, p.screen.1, p.screen.2, p.screen.3
                            ),
                        ),
                    ];
                    Ok(Some(Reply::Bytes(mime, bytes, headers)))
                }
                ("GET", ["frame"]) => {
                    let spec = d.spec_for(id)?;
                    let l = crate::frame::layout(&spec);
                    ok(Json::obj()
                        .set("device", spec.json())
                        .set("width", l.width)
                        .set("height", l.height)
                        .set(
                            "screen",
                            Json::obj()
                                .set("x", l.screen_x)
                                .set("y", l.screen_y)
                                .set("width", spec.width)
                                .set("height", spec.height)
                                .set("radius", l.screen_radius),
                        )
                        .set("units", "points"))
                }
                ("GET", ["frame.svg"]) => {
                    let spec = d.spec_for(id)?;
                    Ok(Some(Reply::Bytes(
                        "image/svg+xml",
                        crate::frame::svg(&spec, None).into_bytes(),
                        vec![],
                    )))
                }
                ("POST", ["touch"]) => {
                    let b = body_json(req)?;
                    ok(d.raw_touch(id, &b)?)
                }
                ("GET", ["stream"]) => {
                    let app = d.live(id, "stream")?;
                    let look = Look::parse(Some(req), None)?;
                    let spec = d.spec_for(id)?;
                    stream_mjpeg(&app, &spec, look, req, stream);
                    Ok(None)
                }
                ("GET", ["ws"]) => {
                    let app = d.live(id, "stream")?;
                    websocket(d, id, &app, req, stream)?;
                    Ok(None)
                }
                ("GET", ["logs"]) => {
                    let tail = req.q("tail").and_then(|t| t.parse().ok()).unwrap_or(200);
                    let all = matches!(req.q("all"), Some("1" | "true"));
                    let verbose = matches!(req.q("verbose"), Some("1" | "true"));
                    let text = d.logs(id, tail, all, verbose)?;
                    if matches!(req.q("follow"), Some("1" | "true")) {
                        follow_logs(&d.paths.device(id).join("logs/app.log"), &text, stream);
                        return Ok(None);
                    }
                    Ok(Some(Reply::Bytes(
                        "text/plain; charset=utf-8",
                        (text + "\n").into_bytes(),
                        vec![],
                    )))
                }
                _ => Err(ApiError::new(
                    404,
                    "not_found",
                    format!("no route {m} {}", req.path),
                )),
            }
        }
        _ => match crate::ext::all().iter().find_map(|e| e.route(d, req)) {
            Some(reply) => reply.map(Some),
            None => Err(ApiError::new(
                404,
                "not_found",
                format!("no route {m} {}", req.path),
            )),
        },
    }
}

/// Encoded images of the screen whenever it changes: a new app frame, or
/// (with touches drawn) a finger moving or a lifted finger's circle fading.
/// `emit` returns false to stop.
/// Receives (image BGRA, width, height, changed region, frame number); false stops.
type LiveEmit<'a> = dyn FnMut(&[u8], usize, usize, Option<crate::frame::PxRect>, u64) -> bool + 'a;

/// Live images of a phone as `look` asks, rendered incrementally: `emit`
/// gets the whole current image (BGRA), its size, the region that changed
/// since the last call (None: anywhere) and the frame number, only when
/// something visible changed. Opaque on `bg` when `opaque`. Idle phones
/// cost one wake-up every half second.
fn live_images(
    app: &Instance,
    spec: &crate::frame::DeviceSpec,
    look: Look,
    opaque: bool,
    fps: f64,
    stop: &dyn Fn() -> bool,
    emit: &mut LiveEmit,
) {
    let (mut last_frame, mut last_seq) = (0u64, 0u64);
    let mut was_animating = false;
    let mut had_touches = false;
    let mut shown = 0u64;
    let tick = Duration::from_secs_f64(1.0 / fps);
    let mut r = crate::frame::Renderer::new(spec, look.frame, look.k, opaque.then_some(look.bg));
    let mut turned = false;
    while !stop() {
        let animating = look.touches && app.touches_animating();
        let timeout = if animating || was_animating {
            tick
        } else {
            Duration::from_millis(500)
        };
        let (f, s) = app.wait_change(last_frame, last_seq, timeout);
        if app.exited().is_some() && f <= last_frame {
            break;
        }
        let touch_changed = look.touches && (s > last_seq || animating || was_animating);
        was_animating = animating;
        last_seq = s;
        let mut dirty = None;
        if f > last_frame {
            let Ok(frame) = app.latest_frame() else {
                continue;
            };
            last_frame = frame.number.max(f);
            shown = frame.number;
            // a landscape frame: the whole image, drawn turned, each time
            // (the incremental renderer draws the portrait device)
            if matches!(frame.orientation, 3 | 4) && frame.width > frame.height {
                let touches = if look.touches {
                    app.live_touches()
                } else {
                    Vec::new()
                };
                let mut p = render(spec, &frame, look, &touches);
                if opaque {
                    for px in p.bgra.as_chunks_mut::<4>().0 {
                        let a = 255 - px[3] as u32;
                        for (c, bgc) in [(0usize, look.bg[2]), (1, look.bg[1]), (2, look.bg[0])] {
                            px[c] = (px[c] as u32 + bgc as u32 * a / 255).min(255) as u8;
                        }
                        px[3] = 255;
                    }
                }
                turned = true;
                if !emit(&p.bgra, p.w, p.h, None, shown) {
                    break;
                }
                std::thread::sleep(tick);
                continue;
            }
            dirty = r.update(&frame.bgra, frame.width, frame.height);
            if std::mem::take(&mut turned) {
                dirty = None; // back from landscape: the whole image
            }
        }
        let touches = if look.touches {
            app.live_touches()
        } else {
            Vec::new()
        };
        let draw_touches = !touches.is_empty() || had_touches;
        if dirty.is_none() && !(touch_changed && draw_touches) {
            continue; // nothing visible changed (an identical frame, or idle)
        }
        had_touches = !touches.is_empty();
        let ok = if touches.is_empty() {
            emit(
                r.image(),
                r.w,
                r.h,
                if draw_touches { None } else { dirty },
                shown,
            )
        } else {
            emit(&r.with_touches(&touches), r.w, r.h, None, shown)
        };
        if !ok {
            break;
        }
        std::thread::sleep(tick);
    }
}

fn stream_mjpeg(
    app: &Instance,
    spec: &crate::frame::DeviceSpec,
    look: Look,
    req: &Request,
    stream: &mut TcpStream,
) {
    let quality = req.q("quality").and_then(|q| q.parse().ok()).unwrap_or(70);
    let limit: u64 = req
        .q("frames")
        .and_then(|q| q.parse().ok())
        .unwrap_or(u64::MAX);
    let fps: f64 = req
        .q("fps")
        .and_then(|q| q.parse().ok())
        .unwrap_or(30.0f64)
        .clamp(0.1, 60.0);
    if http::respond_stream(
        stream,
        200,
        "multipart/x-mixed-replace; boundary=sableframe",
    )
    .is_err()
    {
        return;
    }
    let mut sent = 0u64;
    // An idle stream writes nothing, so look for the client hanging up.
    let probe = stream.try_clone().ok();
    let gone = || {
        let Some(p) = &probe else { return false };
        let mut b = [0u8; 1];
        let _ = p.set_nonblocking(true);
        let r = p.peek(&mut b);
        let _ = p.set_nonblocking(false);
        match r {
            Ok(0) => true,
            Ok(_) => false,
            Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
        }
    };
    live_images(app, spec, look, true, fps, &gone, &mut |img, w, h, _, n| {
        let jpeg = codec::jpeg_from_bgra(img, w, h, quality);
        let head = format!(
            "--sableframe\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nX-Sable-Frame: {n}\r\n\r\n",
            jpeg.len()
        );
        let ok = stream.write_all(head.as_bytes()).is_ok()
            && stream.write_all(&jpeg).is_ok()
            && stream.write_all(b"\r\n").is_ok()
            && stream.flush().is_ok();
        sent += 1;
        ok && sent < limit
    });
}

fn follow_logs(path: &Path, initial: &str, stream: &mut TcpStream) {
    if http::respond_stream(stream, 200, "text/plain; charset=utf-8").is_err() {
        return;
    }
    if stream.write_all(format!("{initial}\n").as_bytes()).is_err() {
        return;
    }
    let mut pos = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if len < pos {
            pos = 0;
        }
        if len > pos {
            let Ok(mut f) = std::fs::File::open(path) else {
                continue;
            };
            use std::io::Seek;
            if f.seek(std::io::SeekFrom::Start(pos)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            let _ = f.take(len - pos).read_to_end(&mut buf);
            pos = len;
            if stream.write_all(&buf).is_err() {
                return;
            }
        } else if stream.write_all(b"").is_err() {
            return;
        }
        let _ = stream.flush();
        // Detect a closed peer: a zero-length peek returns Ok(0) on EOF.
        let _ = stream.set_nonblocking(true);
        let mut probe = [0u8; 1];
        let closed = matches!(stream.peek(&mut probe), Ok(0));
        let _ = stream.set_nonblocking(false);
        if closed {
            return;
        }
    }
}

// ------------------------------------------------------------------ WebSocket

fn ws_send(stream: &Mutex<TcpStream>, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut s = stream.lock().unwrap();
    s.write_all(&crate::ws::frame(opcode, payload))?;
    s.flush()
}

/// Binary messages carry JPEG frames (PNG with ?format=png). Text messages
/// from the client are actions: {"type":"tap","x":..,"y":..}; each gets a
/// text reply with the action's result or error.
fn websocket(
    d: &Arc<Daemon>,
    id: &str,
    app: &Arc<Instance>,
    req: &Request,
    stream: &mut TcpStream,
) -> Result<(), ApiError> {
    let key = req
        .header("sec-websocket-key")
        .ok_or_else(|| ApiError::invalid("not a WebSocket upgrade (no Sec-WebSocket-Key)"))?;
    if key.len() > 64 {
        return Err(ApiError::invalid("Sec-WebSocket-Key is too long"));
    }
    let accept = crate::ws::accept_key(key);
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .map_err(ApiError::internal)?;
    let format = if req.q("format") == Some("png") {
        "png"
    } else {
        "jpeg"
    };
    let quality = req.q("quality").and_then(|q| q.parse().ok()).unwrap_or(70);
    let writer = Arc::new(Mutex::new(stream.try_clone().map_err(ApiError::internal)?));
    let mut reader = stream.try_clone().map_err(ApiError::internal)?;
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let (d, id, writer, closed) = (
            Arc::clone(d),
            id.to_string(),
            Arc::clone(&writer),
            Arc::clone(&closed),
        );
        std::thread::spawn(move || {
            while let Ok((op, payload)) = crate::ws::read_client_frame(&mut reader) {
                match op {
                    0x8 => break,
                    0x9 => {
                        let _ = ws_send(&writer, 0xA, &payload);
                    }
                    0x1 => {
                        let text = String::from_utf8_lossy(&payload);
                        let reply = match Json::parse(&text) {
                            Ok(msg) => {
                                let r = match msg.str("type") {
                                    Some("tap") => d.tap(
                                        &id,
                                        msg.num("x").unwrap_or(-1.0),
                                        msg.num("y").unwrap_or(-1.0),
                                    ),
                                    Some("long_press") => d.long_press(
                                        &id,
                                        msg.num("x").unwrap_or(-1.0),
                                        msg.num("y").unwrap_or(-1.0),
                                        msg.num("duration_ms").unwrap_or(800.0) as u64,
                                    ),
                                    Some(op) => d.unsupported(&id, op),
                                    None => Err(ApiError::invalid("message needs a type")),
                                };
                                match r {
                                    Ok(j) => j.set("type", "result"),
                                    Err(e) => e.json().set("type", "error"),
                                }
                            }
                            Err(e) => ApiError::invalid(e).json().set("type", "error"),
                        };
                        let _ = ws_send(&writer, 0x1, reply.to_string().as_bytes());
                    }
                    _ => {}
                }
            }
            closed.store(true, std::sync::atomic::Ordering::SeqCst);
        });
    }
    let look = Look::parse(Some(req), None)?;
    let spec = d.spec_for(id)?;
    let stop = || closed.load(std::sync::atomic::Ordering::SeqCst);
    // tiles=1: only changed rectangles (see tiles.rs); else whole images
    let tiled = format == "jpeg" && matches!(req.q("tiles"), Some("1" | "true"));
    let fps: f64 = req
        .q("fps")
        .and_then(|q| q.parse().ok())
        .unwrap_or(30.0f64)
        .clamp(0.1, 60.0);
    let mut tiles: Option<crate::tiles::Tiles> = None;
    live_images(
        app,
        &spec,
        look,
        format == "jpeg",
        fps,
        &stop,
        &mut |img, w, h, dirty, n| {
            let bytes = if tiled {
                let t = tiles.get_or_insert_with(|| crate::tiles::Tiles::new(w, h));
                let rects = t.changes(img, dirty);
                if rects.is_empty() {
                    return true;
                }
                crate::tiles::message(img, w, h, &rects, n, quality)
            } else if format == "png" {
                codec::png_from_bgra(img, w, h)
            } else {
                codec::jpeg_from_bgra(img, w, h, quality)
            };
            ws_send(&writer, 0x2, &bytes).is_ok()
        },
    );
    if let Some(status) = app.exited() {
        let _ = ws_send(
            &writer,
            0x1,
            Json::obj()
                .set("type", "exit")
                .set("status", status)
                .to_string()
                .as_bytes(),
        );
    }
    let _ = ws_send(&writer, 0x8, &[]);
    Ok(())
}

/// What to do when an app on the real runtime exits.
const REAL_APP_FAILED_HINT: &str = "a Swift \"Fatal error\", an uncaught exception or an assertion above is the app's own failure: fix the app (often a missing Info.plist key, resource or configuration), reinstall and relaunch. A signal inside a system framework, or `unimplemented` engine lines, means the runtime lacks something the app uses (`sable docs support-matrix`). The whole log: `sable logs` (MCP: get_logs).";

const VIEWER: &str = include_str!("viewer.html");

/// Where a launch's frame ring lives: shared memory when there is some, in
/// this daemon's own directory there (`ring_root`), one directory per device,
/// so an engine's sandbox (Landlock) can allow this daemon's rings without
/// allowing every other app's in /dev/shm.
pub fn ring_root() -> PathBuf {
    PathBuf::from(format!("/dev/shm/sable-{}", std::process::id()))
}

fn ring_path(id: &str, seq: impl std::fmt::Display, run_dir: &Path) -> PathBuf {
    if Path::new("/dev/shm").is_dir() && cfg!(target_os = "linux") {
        let dir = ring_root().join(id);
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new().mode(0o700).create(ring_root());
        if std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .is_ok()
        {
            return dir.join(format!("{seq}.ring"));
        }
    }
    run_dir.join("frames.ring")
}

const DASHBOARD: &str = include_str!("dashboard.html");

#[cfg(test)]
mod status_bar_tests {
    use super::*;

    #[test]
    fn status_bar_settings_become_the_agents_environment() {
        assert!(status_bar_env(&Json::obj()).is_empty());
        let rec = Json::obj().set(
            "status_bar",
            Json::obj()
                .set("time", "live")
                .set("battery", 42.0)
                .set("wifi", 1.0)
                .set("charging", true)
                .set("cellular", false),
        );
        let mut env = status_bar_env(&rec);
        env.sort();
        let want: Vec<(String, String)> = [
            ("SABLE_STATUS_BATTERY", "42"),
            ("SABLE_STATUS_CELLULAR", "0"),
            ("SABLE_STATUS_CHARGING", "1"),
            ("SABLE_STATUS_TIME", "live"),
            ("SABLE_STATUS_WIFI", "1"),
        ]
        .iter()
        .map(|(k, v)| (format!("SIMCTL_CHILD_{k}"), v.to_string()))
        .collect();
        assert_eq!(env, want);
    }
}
