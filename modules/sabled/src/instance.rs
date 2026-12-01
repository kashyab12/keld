//! One running app: an engine process plus the channels the daemon drives it
//! through. For the profile backend these are the input FIFO (JSON-lines touch
//! events) and the shared-memory frame ring with its notify FIFO, exactly the
//! interface `scripts/firstframe-driver.py` and `scripts/fleet` use.
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// The FirstFrame UI profile: fixed 390x844 points at scale 1, BGRA8.
pub const PROFILE_WIDTH: usize = 390;
pub const PROFILE_HEIGHT: usize = 844;
const RING_HEADER: u64 = 4096;
/// Frames the ring keeps. A reader copies one slot (12.6 MB at 3x, about
/// 2.5 ms) and checks its frame number did not change, retrying otherwise,
/// so two give it a whole frame interval. The app maps its ring, so each
/// slot is private memory it carries, and each present rewrites the rows
/// changed since that slot was last written: fewer slots, fewer rows.
const RING_SLOTS: u32 = 2;

#[cfg(target_os = "macos")]
type ModeT = u16;
#[cfg(not(target_os = "macos"))]
type ModeT = u32;
unsafe extern "C" {
    fn mkfifo(path: *const std::ffi::c_char, mode: ModeT) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn waitid(idtype: i32, id: u32, info: *mut u8, options: i32) -> i32;
}
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;
const P_PID: i32 = 1;
const WEXITED: i32 = 4;
#[cfg(target_os = "linux")]
const WNOWAIT: i32 = 0x0100_0000;
#[cfg(not(target_os = "linux"))]
const WNOWAIT: i32 = 0x20;

/// Block until our child `pid` has exited, without reaping it (the caller
/// reaps it through its `Child`, which `kill` also needs).
fn wait_exit(pid: u32) {
    let mut info = [0u8; 256]; // siginfo_t: 128 bytes on Linux and macOS
    loop {
        // SAFETY: a buffer larger than siginfo_t, for our own child.
        let r = unsafe { waitid(P_PID, pid, info.as_mut_ptr(), WEXITED | WNOWAIT) };
        if r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(4 /* EINTR */) {
            return;
        }
    }
}

pub fn make_fifo(path: &Path) -> Result<(), String> {
    let _ = std::fs::remove_file(path);
    let c =
        std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: a valid NUL-terminated path; mkfifo has no other preconditions.
    if unsafe { mkfifo(c.as_ptr(), 0o600) } != 0 {
        return Err(format!(
            "mkfifo {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Opening a FIFO read-write never blocks and keeps it open for both ends.
fn open_fifo(path: &Path) -> Result<File, String> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))
}

#[derive(Clone)]
pub struct Frame {
    pub number: u64,
    pub width: usize,
    pub height: usize,
    /// Pixels per point.
    pub scale: usize,
    /// 1 portrait; 3 landscape_left, 4 landscape_right (the device turned
    /// left or right; the app is upright in the frame, which is wider than tall).
    pub orientation: u32,
    pub bgra: Vec<u8>,
}

/// Operations the in-process view services can decline while handling input.
pub const VIEW_SERVICE_LIMITS: &[(&str, &str)] = &[
    (
        "document_picker",
        "file selection requires a separate picker process",
    ),
    (
        "photo_picker",
        "the photo library requires a separate picker process",
    ),
    (
        "pasteboard_copy",
        "Copy requires this phone's pasteboard service",
    ),
];

#[derive(Default)]
struct Progress {
    input_receipts: bool,
    pending: std::collections::HashMap<u32, bool>,
    // First visibility of the last benchmark marker (FIFO sequence, frame, arrival, last unread frame).
    marker: Option<(u64, u64, Instant, u64)>,
    last_unread: u64,
    refused: Option<(Instant, &'static str, &'static str)>,
    frames: u64,
    exited: Option<String>,
    /// Bumped on every touch event (for overlays that follow fingers).
    touch_seq: u64,
    /// When the latest frames arrived (frame number, time), newest last.
    arrived: std::collections::VecDeque<(u64, Instant)>,
}

/// Fingers as Sable sent them, for drawing touches (screen points).
#[derive(Default)]
struct Touches {
    active: Vec<(f64, f64)>,
    /// The last gesture: its final points and path.
    last: Vec<(f64, f64)>,
    trail: Vec<(f64, f64)>,
    ended: Option<Instant>,
}

/// How long a lifted finger's circle fades out in live video.
const TOUCH_FADE: Duration = Duration::from_millis(300);

pub struct Instance {
    pub bundle_id: String,
    /// The process sabled started (with the fork server: its proxy).
    pub pid: u32,
    /// With the fork server, the file the proxy writes the app's own pid to.
    pid_file: Option<PathBuf>,
    pub started: SystemTime,
    pub backend: &'static str,
    pub log: PathBuf,
    /// Device pixels per point of the frames this app presents.
    pub scale: usize,
    child: Mutex<Option<Child>>,
    input: Option<Mutex<File>>,
    /// Whether {"type":"quit"} ends the app (profile); otherwise SIGTERM.
    quit_by_input: bool,
    ring_path: Option<PathBuf>,
    ring: std::sync::OnceLock<Ring>,
    progress: Mutex<Progress>,
    changed: Condvar,
    events: Mutex<u64>,
    pub bench_tap_response: bool,
    /// Set when sabled stops the app (terminate, relaunch, shutdown).
    stopping: std::sync::atomic::AtomicBool,
    touches: Mutex<Touches>,
    /// Set when the app last used the CPU without presenting frames.
    pub warning: Mutex<Option<String>>,
    /// Input calls in a row that presented no frame (real runtime).
    pub quiet_actions: std::sync::atomic::AtomicU32,
}

/// An open frame ring and its geometry (ui::FrameRing's header).
struct Ring {
    file: File,
    path: PathBuf,
    width: usize,
    height: usize,
    stride: usize,
    slots: u64,
}

impl Ring {
    fn tag(&self, slot: u64) -> std::io::Result<u64> {
        let mut bytes = [0; 8];
        self.file.read_exact_at(&mut bytes, 64 + 8 * slot)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn geometry(&self, slot: u64) -> std::io::Result<(usize, usize, usize, u32)> {
        let mut dims = [0; 8];
        self.file.read_exact_at(&mut dims, 1024 + 8 * slot)?;
        let w = u32::from_le_bytes(dims[..4].try_into().unwrap()) as usize;
        let h = u32::from_le_bytes(dims[4..].try_into().unwrap()) as usize;
        let (w, h, stride) = if w > 0 && h > 0 && w * h == self.width * self.height {
            (w, h, w * 4)
        } else {
            (self.width, self.height, self.stride)
        };
        let mut bytes = [0; 4];
        self.file.read_exact_at(&mut bytes, 1536 + 4 * slot)?;
        let orientation = match u32::from_le_bytes(bytes) {
            o @ (3 | 4) if w > h => o,
            2 if h > w => 2,
            _ => 1,
        };
        Ok((w, h, stride, orientation))
    }
}

// Read the benchmark mark from a particular published slot. If the writer
// reuses it during the read, the first response frame cannot be certified.
impl Ring {
    fn tap_marker(&self, n: u64, scale: usize) -> Result<Option<u64>, ()> {
        if !(1..=4).contains(&scale)
            || self.width < 270 * scale
            || self.height <= 425 * scale
            || n == 0
        {
            return Err(());
        }
        let slot = (n - 1) % self.slots;
        let check_slot = || {
            let mut tag = [0; 8];
            self.file
                .read_exact_at(&mut tag, 64 + 8 * slot)
                .map_err(|_| ())?;
            (u64::from_le_bytes(tag) == n).then_some(()).ok_or(())
        };
        check_slot()?;
        let mut row = [0; 640];
        let at = RING_HEADER
            + slot * (self.stride * self.height) as u64
            + (425 * scale * self.stride + 230 * scale * 4) as u64;
        let cells = &mut row[..40 * scale * 4];
        self.file.read_exact_at(cells, at).map_err(|_| ())?;
        check_slot()?;
        Ok(decode_tap_marker(cells, scale))
    }
}

fn decode_tap_marker(row: &[u8], scale: usize) -> Option<u64> {
    let mut value = 0u64;
    for cell in row.chunks_exact(scale * 4) {
        let pixel = &cell[scale / 2 * 4..][..4];
        let bit = match pixel {
            [0..=23, 0..=23, 0..=23, 255] => 0,
            [233..=255, 233..=255, 233..=255, 255] => 1,
            _ => return None,
        };
        value = (value << 1) | bit;
    }
    (value >> 32 == 0xa7).then_some(value & 0xffff_ffff)
}

pub struct ProfileLaunch<'a> {
    pub engine_bin: &'a Path,
    pub engine: &'a str,
    pub executable: &'a Path,
    pub info_bplist: &'a Path,
    pub providers: &'a Path,
    pub run_dir: &'a Path,
    pub ring_path: PathBuf,
    pub log: &'a Path,
    pub budget: u64,
}

/// What Sable's in-process agent needs to give a real-runtime app a screen
/// and input (`sable sim --agent ... --frame-ring ... --input ...`).
pub struct AgentSetup<'a> {
    pub agent: &'a Path,
    pub device_type: Option<&'a Path>,
    pub run_dir: &'a Path,
    pub ring_path: PathBuf,
    /// Screen in device pixels and pixels per point.
    pub width_px: u32,
    pub height_px: u32,
    pub scale: u32,
}

pub struct SimLaunch<'a> {
    pub engine_bin: &'a Path,
    pub root: &'a Path,
    pub host_libs: &'a Path,
    /// the Mac-built dyld shared cache (runtimes that ship none)
    pub dyld_cache: Option<&'a Path>,
    pub cache: &'a Path,
    pub home: &'a Path,
    pub executable: &'a Path,
    pub log: &'a Path,
    pub env: Vec<(String, String)>,
    pub agent: Option<AgentSetup<'a>>,
    /// Launch through the fork server in this directory (`sable sim --zygote`).
    pub zygote: Option<&'a Path>,
    /// What a zygote template may write besides each launch's own files
    /// (the sandbox's SABLE_SANDBOX_LAUNCH_ROOT, ':'-separated): the devices
    /// directory and this daemon's ring directory.
    pub launch_root: Option<&'a Path>,
}

/// The network policy of every phone (the engine's SABLE_NETWORK): this
/// daemon's SABLE_PHONE_NETWORK, else SABLE_NETWORK if the operator set it,
/// else "on" (the internet, without the host's private, link-local and
/// metadata addresses: docs/security.md). off | loopback | on | open.
pub fn phone_network() -> String {
    for k in ["SABLE_PHONE_NETWORK", "SABLE_NETWORK"] {
        if let Ok(v) = std::env::var(k)
            && matches!(v.as_str(), "off" | "loopback" | "on" | "open")
        {
            return v;
        }
    }
    "on".into()
}

/// The daemon broker for a runtime (`sable sim --broker`, the engine's
/// darwin/daemons.rs): system daemons such as trustd run once for this
/// sabled, started on their first lookup and shared by its phones, never by
/// another sabled's. Its socket is in a directory only this user can enter.
/// It exits when sabled does (its stdin is a pipe only sabled holds).
fn daemon_broker(engine_bin: &Path, root: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    static BROKERS: std::sync::Mutex<Vec<(PathBuf, PathBuf, std::process::Child)>> =
        std::sync::Mutex::new(Vec::new());
    if std::env::var("SABLE_DAEMONS").as_deref() == Ok("off") || root.as_os_str().is_empty() {
        return None;
    }
    let mut g = BROKERS.lock().unwrap();
    g.retain_mut(|(_, _, c)| matches!(c.try_wait(), Ok(None)));
    if let Some((_, sock, _)) = g.iter().find(|(r, _, _)| r == root) {
        return Some(sock.clone());
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&root, &mut h);
    let dir = crate::store::Paths::from_env()
        .home
        .join("daemons")
        .join(format!("{:016x}", std::hash::Hasher::finish(&h)));
    std::fs::create_dir_all(dir.join("home")).ok()?;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    let sock = dir.join("broker.sock");
    let _ = std::fs::remove_file(&sock);
    let log = std::fs::File::create(dir.join("broker.log")).ok()?;
    let child = Command::new(engine_bin)
        .arg("sim")
        .arg("--broker")
        .arg(&sock)
        .arg("--root")
        .arg(root)
        .arg("--home")
        .arg(dir.join("home"))
        .env(
            "SABLE_BROKER_BUNDLES",
            crate::store::Paths::from_env().home.join("bundles"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .ok()?;
    for _ in 0..200 {
        if sock.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    g.push((root.to_path_buf(), sock.clone(), child));
    Some(sock)
}

fn log_files(log: &Path) -> Result<(Stdio, Stdio), String> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let g = f.try_clone().map_err(|e| e.to_string())?;
    Ok((Stdio::from(f), Stdio::from(g)))
}

fn log_line(log: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// The FIFOs a launch talks through: input (events in) and notify (frames out).
struct Channels {
    input_path: PathBuf,
    notify_path: PathBuf,
    input: File,
    notify: File,
}
fn channels(run_dir: &Path) -> Result<Channels, String> {
    std::fs::create_dir_all(run_dir).map_err(|e| e.to_string())?;
    let input_path = run_dir.join("input.fifo");
    let notify_path = run_dir.join("notify.fifo");
    make_fifo(&input_path)?;
    make_fifo(&notify_path)?;
    Ok(Channels {
        input: open_fifo(&input_path)?,
        notify: open_fifo(&notify_path)?,
        input_path,
        notify_path,
    })
}

impl Instance {
    #[allow(clippy::too_many_arguments)]
    fn start(
        bundle_id: &str,
        backend: &'static str,
        log: &Path,
        mut cmd: Command,
        channels: Option<Channels>,
        ring_path: Option<PathBuf>,
        scale: usize,
        quit_by_input: bool,
        pid_file: Option<PathBuf>,
    ) -> Result<Arc<Instance>, String> {
        let (out, err) = log_files(log)?;
        let child = cmd
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("spawn {:?}: {e}", cmd.get_program()))?;
        let (input, notify) = match channels {
            Some(c) => (Some(Mutex::new(c.input)), Some(c.notify)),
            None => (None, None),
        };
        let instance = Arc::new(Instance {
            bundle_id: bundle_id.to_string(),
            pid: child.id(),
            pid_file,
            started: SystemTime::now(),
            backend,
            log: log.to_path_buf(),
            scale,
            child: Mutex::new(Some(child)),
            input,
            quit_by_input,
            ring_path,
            ring: std::sync::OnceLock::new(),
            progress: Mutex::new(Progress::default()),
            changed: Condvar::new(),
            events: Mutex::new(0),
            bench_tap_response: std::env::var_os("SABLE_BENCH_TAP_RESPONSE").as_deref()
                == Some(std::ffi::OsStr::new("1")),
            stopping: std::sync::atomic::AtomicBool::new(false),
            touches: Mutex::new(Touches::default()),
            warning: Mutex::new(None),
            quiet_actions: std::sync::atomic::AtomicU32::new(0),
        });
        let sentinel = match &notify {
            Some(n) => Some(n.try_clone().map_err(|e| e.to_string())?),
            None => None,
        };
        Self::spawn_waiter(&instance, sentinel);
        if let Some(notify) = notify {
            // Frames: each notify line is "n slot [sha]"; "exit" is our sentinel.
            let reader = Arc::clone(&instance);
            std::thread::spawn(move || {
                for line in BufReader::new(notify).lines() {
                    let Ok(line) = line else { break };
                    if line == "exit" {
                        break;
                    }
                    if line == "input_receipts" {
                        reader.progress.lock().unwrap().input_receipts = true;
                        continue;
                    }
                    if let Some(id) = line
                        .strip_prefix("input_complete ")
                        .and_then(|v| v.parse::<u32>().ok())
                    {
                        if let Some(done) = reader.progress.lock().unwrap().pending.get_mut(&id) {
                            *done = true;
                            reader.changed.notify_all();
                        }
                        continue;
                    }
                    if let Some(name) = line.strip_prefix("not_supported ")
                        && let Some(&(service, reason)) =
                            VIEW_SERVICE_LIMITS.iter().find(|(key, _)| *key == name)
                    {
                        reader.progress.lock().unwrap().refused =
                            Some((Instant::now(), service, reason));
                        reader.changed.notify_all();
                        continue;
                    }
                    if let Some(n) = line.split(' ').next().and_then(|n| n.parse::<u64>().ok()) {
                        let ring = reader.open_ring();
                        let arrived = Instant::now();
                        let marker = if reader.bench_tap_response {
                            ring.ok_or(()).and_then(|r| r.tap_marker(n, reader.scale))
                        } else {
                            Ok(None)
                        };
                        let mut p = reader.progress.lock().unwrap();
                        if n > p.frames {
                            if n > p.frames + 1 {
                                p.last_unread = n - 1;
                            }
                            match marker {
                                Err(()) => p.last_unread = n,
                                Ok(Some(id)) if p.marker.is_none_or(|m| m.0 != id) => {
                                    p.marker = Some((id, n, arrived, p.last_unread));
                                }
                                _ => {}
                            }
                            p.arrived.push_back((n, arrived));
                            if p.arrived.len() > 64 {
                                p.arrived.pop_front();
                            }
                        }
                        p.frames = p.frames.max(n);
                        reader.changed.notify_all();
                    }
                }
            });
        }
        Ok(instance)
    }

    pub fn launch_profile(bundle_id: &str, p: ProfileLaunch) -> Result<Arc<Instance>, String> {
        let frames = p.run_dir.join("frames");
        std::fs::create_dir_all(&frames).map_err(|e| e.to_string())?;
        let ch = channels(p.run_dir)?;
        let mut cmd = Command::new(p.engine_bin);
        cmd.arg("run")
            .arg(p.executable)
            .arg(p.engine)
            .arg(p.budget.to_string())
            .arg("--main");
        for lib in ["UIKit", "Foundation", "libobjc", "libSystem"] {
            cmd.arg("--lib")
                .arg(p.providers.join(format!("{lib}.dylib")));
        }
        cmd.arg("--info-plist")
            .arg(p.info_bplist)
            .arg("--input")
            .arg(&ch.input_path)
            .arg("--frames")
            .arg(&frames)
            .arg("--frame-ring")
            .arg(&p.ring_path)
            .arg("--frame-notify")
            .arg(&ch.notify_path)
            .arg("--frame-slots")
            .arg(RING_SLOTS.to_string());
        log_line(
            p.log,
            &format!(
                "[sabled] launch {bundle_id}: {} (engine {})",
                p.executable.display(),
                p.engine
            ),
        );
        Self::start(
            bundle_id,
            "profile",
            p.log,
            cmd,
            Some(ch),
            Some(p.ring_path),
            1,
            true,
            None,
        )
    }

    pub fn launch_sim(bundle_id: &str, s: SimLaunch) -> Result<Arc<Instance>, String> {
        std::fs::create_dir_all(s.home).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(s.cache).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(s.engine_bin);
        cmd.arg("sim");
        if let Some(sock) = daemon_broker(s.engine_bin, s.root) {
            cmd.env("SABLE_DAEMON_SOCK", sock);
        }
        cmd.env("SABLE_NETWORK", phone_network());
        let mut pid_file = None;
        if let Some(z) = s.zygote {
            // fork this launch from a template parked before the app's
            // initializers (darwin/zygote.rs); the proxy records the app's pid
            let f = s.log.with_extension("pid");
            let _ = std::fs::remove_file(&f);
            cmd.arg("--zygote").arg(z).env("SABLE_ZYGOTE_PIDFILE", &f);
            if let Some(r) = s.launch_root {
                cmd.env("SABLE_SANDBOX_LAUNCH_ROOT", r);
            }
            pid_file = Some(f);
        }
        cmd.arg("--root").arg(s.root);
        let mut ch = None;
        let mut ring_path = None;
        let mut scale = 1;
        if let Some(a) = &s.agent {
            let c = channels(a.run_dir)?;
            if let Some(dt) = a.device_type {
                cmd.arg("--device-type").arg(dt);
            }
            cmd.arg("--agent")
                .arg(a.agent)
                .arg("--frame-ring")
                .arg(&a.ring_path)
                .arg("--frame-notify")
                .arg(&c.notify_path)
                .arg("--frame-slots")
                .arg(RING_SLOTS.to_string())
                .arg("--input")
                .arg(&c.input_path);
            // The screen: Sable's display services read SABLE_SCREEN_*, the
            // agent (in the guest) reads the same names through SIMCTL_CHILD_.
            for (k, v) in [
                ("SABLE_SCREEN_WIDTH", a.width_px),
                ("SABLE_SCREEN_HEIGHT", a.height_px),
                ("SABLE_SCREEN_SCALE", a.scale),
            ] {
                cmd.env(k, v.to_string())
                    .env(format!("SIMCTL_CHILD_{k}"), v.to_string());
            }
            ring_path = Some(a.ring_path.clone());
            scale = a.scale.max(1) as usize;
            ch = Some(c);
        }
        cmd.arg(s.executable)
            .env("SABLE_SIM_CACHE", s.cache)
            .env("SABLE_SIM_HOME", s.home);
        if !s.host_libs.as_os_str().is_empty() {
            cmd.env("SABLE_SIM_HOST_LIBS", s.host_libs);
        } else {
            cmd.env_remove("SABLE_SIM_HOST_LIBS");
        }
        if let Some(d) = s.dyld_cache {
            cmd.env("SABLE_SIM_DYLD_CACHE", d);
        }
        cmd.env("SABLE_CPUS", phone_cpus());
        for (k, v) in &s.env {
            cmd.env(k, v);
        }
        log_line(
            s.log,
            &format!(
                "[sabled] launch {bundle_id}: {} (real iOS runtime at {}{})",
                s.executable.display(),
                s.root.display(),
                if s.agent.is_some() {
                    ", with Sable's agent"
                } else {
                    ", headless: no agent"
                }
            ),
        );
        Self::start(
            bundle_id,
            "ios-simulator",
            s.log,
            cmd,
            ch,
            ring_path,
            scale,
            false,
            pid_file,
        )
    }

    /// Build the fork-server template for a launch of this app ahead of time
    /// (`sable sim --zygote DIR --zygote-prewarm`), in the background: the
    /// first launch is then a warm one. The template's key leaves out the
    /// per-launch files, so they are not needed here.
    pub fn prewarm_sim(s: SimLaunch) {
        let Some(z) = s.zygote else {
            return;
        };
        let mut cmd = Command::new(s.engine_bin);
        cmd.arg("sim")
            .arg("--zygote")
            .arg(z)
            .arg("--zygote-prewarm");
        if let Some(sock) = daemon_broker(s.engine_bin, s.root) {
            cmd.env("SABLE_DAEMON_SOCK", sock);
        }
        cmd.env("SABLE_NETWORK", phone_network());
        if let Some(r) = s.launch_root {
            cmd.env("SABLE_SANDBOX_LAUNCH_ROOT", r);
        }
        cmd.arg("--root").arg(s.root);
        if let Some(a) = &s.agent {
            if let Some(dt) = a.device_type {
                cmd.arg("--device-type").arg(dt);
            }
            cmd.arg("--agent").arg(a.agent);
            for (k, v) in [
                ("SABLE_SCREEN_WIDTH", a.width_px),
                ("SABLE_SCREEN_HEIGHT", a.height_px),
                ("SABLE_SCREEN_SCALE", a.scale),
            ] {
                cmd.env(k, v.to_string())
                    .env(format!("SIMCTL_CHILD_{k}"), v.to_string());
            }
        }
        cmd.arg(s.executable)
            .env("SABLE_SIM_CACHE", s.cache)
            .env("SABLE_SIM_HOME", s.home);
        if !s.host_libs.as_os_str().is_empty() {
            cmd.env("SABLE_SIM_HOST_LIBS", s.host_libs);
        } else {
            cmd.env_remove("SABLE_SIM_HOST_LIBS");
        }
        if let Some(d) = s.dyld_cache {
            cmd.env("SABLE_SIM_DYLD_CACHE", d);
        }
        cmd.env("SABLE_CPUS", phone_cpus());
        for (k, v) in &s.env {
            cmd.env(k, v);
        }
        let log = s.log.to_path_buf();
        cmd.stdin(Stdio::null()).stdout(Stdio::null());
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
        {
            Ok(f) => cmd.stderr(f),
            Err(_) => cmd.stderr(Stdio::null()),
        };
        if let Ok(mut c) = cmd.spawn() {
            std::thread::spawn(move || {
                let _ = c.wait();
            });
        }
    }

    /// The app's own process: the forked child with the fork server (once
    /// it has started), else the process sabled started.
    pub fn app_pid(&self) -> u32 {
        self.pid_file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(self.pid)
    }

    /// Open the frame ring once its creator has written the header.
    fn open_ring(&self) -> Option<&Ring> {
        if let Some(r) = self.ring.get() {
            return Some(r);
        }
        let path = self.ring_path.as_ref()?;
        let file = File::open(path).ok()?;
        let mut h = [0u8; 28];
        file.read_exact_at(&mut h, 0).ok()?;
        if &h[..8] != b"SABLRING" {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes(h[at..at + 4].try_into().unwrap()) as usize;
        let (width, height, stride, slots) = (word(12), word(16), word(20), word(24));
        if width == 0 || height == 0 || stride < width * 4 || slots == 0 || slots > 64 {
            return None;
        }
        let _ = self.ring.set(Ring {
            file,
            path: path.clone(),
            width,
            height,
            stride,
            slots: slots as u64,
        });
        self.ring.get()
    }

    fn spawn_waiter(instance: &Arc<Instance>, mut sentinel: Option<File>) {
        let me = Arc::clone(instance);
        std::thread::spawn(move || {
            let status = loop {
                // wakes at exit (a 25 ms poll here delayed every stop and relaunch)
                wait_exit(me.pid);
                let polled = {
                    let mut guard = me.child.lock().unwrap();
                    match guard.as_mut() {
                        Some(c) => c.try_wait().map_err(|e| e.to_string()),
                        None => Err("child handle lost".into()),
                    }
                };
                match polled {
                    Ok(Some(status)) => break describe_status(status),
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(e) => break e,
                }
            };
            if let Some(s) = sentinel.as_mut() {
                let _ = s.write_all(b"exit\n");
            }
            let status = if me.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                format!("stopped by sabled (terminate or a new launch), {status}")
            } else {
                status
            };
            if let Ok(mut log) = std::fs::OpenOptions::new().append(true).open(&me.log) {
                let _ = writeln!(log, "[sabled] {} exited: {status}", me.bundle_id);
            }
            let mut p = me.progress.lock().unwrap();
            p.exited = Some(status);
            me.changed.notify_all();
        });
    }

    /// When the first frame after frame `n` arrived, if it is still recorded.
    pub fn arrived_after(&self, n: u64) -> Option<Instant> {
        let p = self.progress.lock().unwrap();
        p.arrived.iter().find(|(m, _)| *m > n).map(|(_, t)| *t)
    }

    /// The first published frame carrying this touch-down's visible token.
    pub fn wait_tap_response(
        &self,
        seq: u64,
        before: u64,
        start: Instant,
    ) -> Result<(u64, Duration), &'static str> {
        let deadline = start + Duration::from_millis(250);
        let mut p = self.progress.lock().unwrap();
        loop {
            if let Some((id, frame, at, unread)) = p.marker {
                if id > seq {
                    return Err("superseded");
                }
                if id == seq {
                    if frame <= before || at < start {
                        return Err("stale");
                    }
                    if unread > before {
                        return Err("unread_frame");
                    }
                    if at > deadline {
                        return Err("timeout");
                    }
                    return Ok((frame, at - start));
                }
            }
            if p.exited.is_some() {
                return Err("app_exited");
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(if p.last_unread > before {
                    "unread_frame"
                } else {
                    "timeout"
                });
            }
            p = self.changed.wait_timeout(p, remaining).unwrap().0;
        }
    }

    pub fn service_refused_since(&self, start: Instant) -> Option<(&'static str, &'static str)> {
        self.progress
            .lock()
            .unwrap()
            .refused
            .filter(|(time, _, _)| *time >= start)
            .map(|(_, service, reason)| (service, reason))
    }

    pub fn frames(&self) -> u64 {
        self.progress.lock().unwrap().frames
    }
    /// Orientation from a published slot, including on a late rotate after timeout.
    pub fn frame_orientation(&self) -> Option<u32> {
        let ring = self.open_ring()?;
        for _ in 0..8 {
            let n = self.frames();
            let slot = n.checked_sub(1)? % ring.slots;
            let tag = ring.tag(slot).ok()?;
            let (width, height, _, orientation) = ring.geometry(slot).ok()?;
            if tag >= n && ring.tag(slot).ok()? == tag {
                return (matches!(orientation, 3 | 4) == (width > height)).then_some(orientation);
            }
        }
        None
    }
    pub fn exited(&self) -> Option<String> {
        self.progress.lock().unwrap().exited.clone()
    }
    /// Whether this app presents frames (it has a frame ring).
    pub fn has_frames(&self) -> bool {
        self.ring_path.is_some()
    }
    /// Whether this app takes input events.
    pub fn takes_input(&self) -> bool {
        self.input.is_some()
    }

    /// Wait until at least `n` frames were presented, the app exits, or timeout.
    pub fn wait_frames(&self, n: u64, timeout: Duration) -> u64 {
        let deadline = Instant::now() + timeout;
        let mut p = self.progress.lock().unwrap();
        while p.frames < n && p.exited.is_none() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            p = self.changed.wait_timeout(p, deadline - now).unwrap().0;
        }
        p.frames
    }

    /// The newest presented frame, read consistently from the ring.
    pub fn latest_frame(&self) -> Result<Frame, String> {
        let ring = self
            .open_ring()
            .ok_or("the app has not presented a frame yet")?;
        for _ in 0..8 {
            let n = self.frames();
            if n == 0 {
                return Err("the app has not presented a frame yet".into());
            }
            let slot = (n - 1) % ring.slots;
            let size = ring.stride * ring.height;
            let before = ring.tag(slot).map_err(|e| e.to_string())?;
            let mut raw = vec![0u8; size];
            ring.file
                .read_exact_at(&mut raw, RING_HEADER + slot * size as u64)
                .map_err(|e| e.to_string())?;
            let (width, height, stride, orientation) =
                ring.geometry(slot).map_err(|e| e.to_string())?;
            if before >= n && before == ring.tag(slot).map_err(|e| e.to_string())? {
                let bgra = if stride == width * 4 {
                    raw
                } else {
                    raw.chunks(stride)
                        .flat_map(|r| r[..width * 4].to_vec())
                        .collect()
                };
                return Ok(Frame {
                    number: before,
                    width,
                    height,
                    scale: self.scale,
                    orientation,
                    bgra,
                });
            }
        }
        Err("frame ring kept changing while reading".into())
    }

    /// Track a touch line (ours: "touch" with phase and x/y or touches).
    fn note_touch(&self, line: &str) {
        let Ok(v) = crate::json::Json::parse(line) else {
            return;
        };
        if v.str("type") != Some("touch") {
            return;
        }
        let points: Vec<(f64, f64)> = match (v.get("touches"), v.num("x"), v.num("y")) {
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
            _ => return,
        };
        let mut t = self.touches.lock().unwrap();
        match v.str("phase") {
            Some("began") => {
                t.trail.clear();
                t.active = points.clone();
                t.ended = None;
            }
            Some("moved") => t.active = points.clone(),
            _ => {
                t.active.clear();
                t.ended = Some(Instant::now());
            }
        }
        if t.trail.len() < 400 {
            t.trail.push(points[0]);
        }
        t.last = points;
        drop(t);
        let mut p = self.progress.lock().unwrap();
        p.touch_seq += 1;
        self.changed.notify_all();
    }

    /// Fingers to draw in live video now: down ones, and lifted ones fading.
    pub fn live_touches(&self) -> Vec<crate::frame::Touch> {
        let t = self.touches.lock().unwrap();
        if !t.active.is_empty() {
            return t
                .active
                .iter()
                .map(|&(x, y)| crate::frame::Touch { x, y, alpha: 1.0 })
                .collect();
        }
        match t.ended {
            Some(e) if e.elapsed() < TOUCH_FADE => {
                let a = 1.0 - e.elapsed().as_secs_f64() / TOUCH_FADE.as_secs_f64();
                t.last
                    .iter()
                    .map(|&(x, y)| crate::frame::Touch { x, y, alpha: a })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The most recent gesture, for a still screenshot: where its fingers
    /// ended, plus a faint trail for drags.
    /// CPU time the app's process has used so far (Linux), in seconds.
    pub fn cpu_seconds(&self) -> Option<f64> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.app_pid())).ok()?;
        // fields after the parenthesised command: state is field 3, utime 14, stime 15
        let rest = stat.rsplit_once(')')?.1;
        let f: Vec<&str> = rest.split_whitespace().collect();
        let ticks: f64 = f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?;
        Some(ticks / 100.0)
    }

    pub fn recent_touches(&self) -> Vec<crate::frame::Touch> {
        let t = self.touches.lock().unwrap();
        let mut v: Vec<crate::frame::Touch> = Vec::new();
        if t.trail.len() > 2 {
            let step = (t.trail.len() / 24).max(1);
            v.extend(
                t.trail
                    .iter()
                    .step_by(step)
                    .map(|&(x, y)| crate::frame::Touch { x, y, alpha: 0.25 }),
            );
        }
        let now: &Vec<(f64, f64)> = if t.active.is_empty() {
            &t.last
        } else {
            &t.active
        };
        v.extend(
            now.iter()
                .map(|&(x, y)| crate::frame::Touch { x, y, alpha: 1.0 }),
        );
        v
    }

    /// Whether a lifted finger is still fading (live video keeps drawing).
    pub fn touches_animating(&self) -> bool {
        let t = self.touches.lock().unwrap();
        !t.active.is_empty() || t.ended.is_some_and(|e| e.elapsed() < TOUCH_FADE)
    }

    /// Wait until a new frame or touch event, or `timeout`. Returns (frames, touch_seq).
    pub fn wait_change(&self, frames: u64, touch_seq: u64, timeout: Duration) -> (u64, u64) {
        let deadline = Instant::now() + timeout;
        let mut p = self.progress.lock().unwrap();
        while p.frames <= frames && p.touch_seq <= touch_seq && p.exited.is_none() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            p = self.changed.wait_timeout(p, deadline - now).unwrap().0;
        }
        (p.frames, p.touch_seq)
    }

    /// Send JSON-lines input events.
    pub fn send_event(&self, line: &str, confirm: bool) -> Result<(u64, Option<u32>), String> {
        let input = self
            .input
            .as_ref()
            .ok_or("this app takes no input events")?;
        let mut fifo = input.lock().unwrap();
        let mut events = self.events.lock().unwrap();
        let mut p = self.progress.lock().unwrap();
        if let Some(status) = &p.exited {
            return Err(format!("the app is not running ({status})"));
        }
        let sequence = *events + 1;
        let id = if confirm && p.input_receipts {
            let id = u32::try_from(sequence).map_err(|_| "input sequence exhausted")?;
            p.pending.insert(id, false);
            Some(id)
        } else {
            None
        };
        drop(p);
        let data = match id {
            Some(id) => format!("{{\"receipt\":{id},{}\n", &line[1..]),
            None => format!("{line}\n"),
        };
        if let Err(e) = fifo.write_all(data.as_bytes()) {
            if let Some(id) = id {
                self.progress.lock().unwrap().pending.remove(&id);
            }
            return Err(e.to_string());
        }
        *events += 1;
        drop(events);
        drop(fifo);
        self.note_touch(line);
        Ok((sequence, id))
    }

    pub fn wait_input_complete(&self, id: u32, timeout: Duration) -> bool {
        let p = self.progress.lock().unwrap();
        let (mut p, _) = self
            .changed
            .wait_timeout_while(p, timeout, |p| {
                p.exited.is_none() && p.pending.get(&id) == Some(&false)
            })
            .unwrap();
        p.pending.remove(&id) == Some(true)
    }

    /// Ask the app to quit (profile: the quit event; otherwise SIGTERM), then
    /// SIGKILL after `grace`.
    /// Stop the app for a new launch on its phone: SIGKILL, as iOS ends an
    /// app it relaunches. A guest's own SIGTERM path took about 8 ms, all of
    /// it on the next launch's time. Forked apps (darwin/zygote.rs) are not
    /// the proxy's children, so both get it; before the proxy has written
    /// the app's pid only SIGTERM reaches the app (the proxy forwards it).
    pub fn replace(&self) {
        let app = self.app_pid();
        if self.quit_by_input
            || self.exited().is_some()
            || (self.pid_file.is_some() && app == self.pid)
        {
            return self.terminate(Duration::from_secs(2));
        }
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // SAFETY: plain syscalls on our own child and the app it started.
        unsafe {
            if app != self.pid {
                kill(app as i32, SIGKILL);
            }
            kill(self.pid as i32, SIGKILL);
        }
        self.wait_frames(u64::MAX, Duration::from_secs(5));
        if let Some(r) = self.ring.get() {
            let _ = std::fs::remove_file(&r.path);
        }
    }

    pub fn terminate(&self, grace: Duration) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if self.exited().is_none() {
            if let (true, Some(input)) = (self.quit_by_input, &self.input) {
                let _ = input.lock().unwrap().write_all(b"{\"type\":\"quit\"}\n");
            } else {
                // SAFETY: plain syscall on our own child's pid.
                unsafe { kill(self.pid as i32, SIGTERM) };
            }
            let deadline = Instant::now() + grace;
            let mut p = self.progress.lock().unwrap();
            while p.exited.is_none() && Instant::now() < deadline {
                p = self
                    .changed
                    .wait_timeout(p, deadline.saturating_duration_since(Instant::now()))
                    .unwrap()
                    .0;
            }
            let running = p.exited.is_none();
            drop(p);
            if running {
                if let Some(c) = self.child.lock().unwrap().as_mut() {
                    let _ = c.kill();
                }
                self.wait_frames(u64::MAX, Duration::from_secs(5));
            }
        }
        if let Some(r) = self.ring.get() {
            let _ = std::fs::remove_file(&r.path);
        }
    }
}

fn describe_status(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(0), _) => "exit 0".into(),
        (Some(125), _) => "exit 125: the app could not start".into(),
        (Some(c), _) => format!("exit {c}"),
        (None, Some(s)) => format!("killed by signal {s}"),
        _ => "unknown".into(),
    }
}

/// Last non-empty lines of a log, for error messages.
/// Engine lines that say a call is missing, repeated often and rarely the cause.
pub fn is_engine_noise(line: &str) -> bool {
    line.starts_with("[sable ")
        && (line.contains("unimplemented mach") || line.contains("unimplemented MIG"))
        || line.contains("IOSurface not available")
}

/// Why an app stopped, from its latest launch's log: the lines that name a
/// failure (a Swift fatal error, an uncaught exception, an assertion, a
/// signal) first, then the last lines, without engine noise.
pub fn log_diagnosis(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let launch = text
        .rfind("[sabled] launch")
        .map_or(&text[..], |i| &text[i..]);
    let lines: Vec<&str> = launch
        .lines()
        .filter(|l| !l.trim().is_empty() && !is_engine_noise(l))
        .collect();
    // register dumps, stack frames and object descriptions say little on their own
    let detail = |l: &str| {
        let t = l.trim_start();
        l.starts_with(char::is_whitespace)
            || t.starts_with("frame 0x")
            || (t.starts_with('x') && t.contains("=0x"))
            || t == "{"
            || t == "}"
            || t.starts_with("[sable-agent]")
    };
    let app_line = |l: &str| !l.starts_with('[') && !detail(l);
    const KEYS: &[&str] = &[
        "fatal error",
        "terminating app",
        "uncaught exception",
        "assertion failed",
        "precondition failed",
        "abort",
        "error:",
        "exception",
        "signal ",
        "library not loaded",
        "symbol not found",
    ];
    let is_key = |l: &str| {
        let low = l.to_ascii_lowercase();
        !l.starts_with("[sabled]") && !detail(l) && KEYS.iter().any(|k| low.contains(k))
    };
    let mut what: Vec<&str> = Vec::new();
    if let Some(first) = lines.iter().position(|l| is_key(l)) {
        // the app's own lines just before the failure often say why
        let mut ctx: Vec<&str> = lines[..first]
            .iter()
            .rev()
            .take_while(|l| app_line(l))
            .take(3)
            .copied()
            .collect();
        ctx.reverse();
        what.extend(ctx);
        for l in &lines[first..] {
            if is_key(l) && !what.contains(l) {
                what.push(l);
            }
        }
    }
    let what = &what[..what.len().min(6)];
    let plain: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !detail(l) && !what.contains(l))
        .collect();
    let tail = &plain[plain.len().saturating_sub(3)..];
    let mut out = String::new();
    if !what.is_empty() {
        out.push_str("What failed:\n");
        out.push_str(&what.join("\n"));
        if !tail.is_empty() {
            out.push_str("\nLast lines:\n");
        }
    }
    out.push_str(&tail.join("\n"));
    out
}

/// dyld's "Symbol not found" in the latest launch, for a symbol of a system
/// framework: (symbol, framework). The app calls an API this iOS version
/// lacks. The framework is dyld's "Expected in" path when the log has it,
/// else the Swift module in the mangled name; a module the app bundles
/// itself (`app/Frameworks/NAME.framework`) is not a system framework.
pub fn missing_symbol(path: &Path, app: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let launch = text
        .rfind("[sabled] launch")
        .map_or(&text[..], |i| &text[i..]);
    let i = launch.find("Symbol not found: ")?;
    let rest = &launch[i + "Symbol not found: ".len()..];
    let symbol = rest.lines().next()?.trim().to_string();
    if let Some(e) = rest.find("Expected in:") {
        let fw = rest[e + "Expected in:".len()..]
            .lines()
            .next()?
            .split_whitespace()
            .last()?
            .to_string();
        // the runtime's own frameworks (Sable logs their host path, under the
        // runtime root), not one inside an app bundle
        let system =
            !fw.contains(".app/") && (fw.contains("/System/Library/") || fw.contains("/usr/lib/"));
        return system.then(|| (symbol, fw.rsplit('/').next().unwrap_or(&fw).to_string()));
    }
    // _$s7SwiftUI...: the module is the first identifier
    let m = symbol.trim_start_matches('_').strip_prefix("$s")?;
    let digits: String = m.chars().take_while(|c| c.is_ascii_digit()).collect();
    let n: usize = digits.parse().ok()?;
    let module = m.get(digits.len()..digits.len() + n)?.to_string();
    if app
        .join("Frameworks")
        .join(format!("{module}.framework"))
        .exists()
    {
        return None;
    }
    Some((symbol, module))
}

pub fn log_tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// The CPUs each phone may use (SABLE_CPUS for the engine: hw.ncpu,
/// QOS_MAX_PARALLELISM and the workqueue's constrained pool follow it):
/// the daemon's SABLE_PHONE_CPUS, else 1. A phone is one tenant of a shared
/// host. With every host CPU, 32 animating phones on a c8g.4xlarge used 3.4x
/// the CPU for the same frames (CoreAnimation's CPU renderer fans each frame
/// out with dispatch_apply), and 25 threads each instead of 4. A launch's own
/// environment (`env`) still overrides it.
fn phone_cpus() -> String {
    std::env::var("SABLE_PHONE_CPUS")
        .ok()
        .filter(|v| v.parse::<u32>().is_ok_and(|n| n > 0))
        .unwrap_or_else(|| "1".into())
}

#[cfg(test)]
mod missing_symbol_tests {
    #[test]
    fn finds_a_system_symbol_dyld_could_not_bind() {
        let dir = std::env::temp_dir().join(format!("sable-sym-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("app.log");
        let app = dir.join("X.app");
        std::fs::write(
            &log,
            "[sabled] launch dev.x: /a/X\ndyld[42]: Symbol not found: _$s7SwiftUI4ViewPAAE3fooyyF\n  Referenced from: <0A1B> /a/X.app/X\n  Expected in:     <9C8D> /System/Library/Frameworks/SwiftUI.framework/SwiftUI\n[sabled] dev.x exited: signal 6\n",
        )
        .unwrap();
        assert_eq!(
            super::missing_symbol(&log, &app),
            Some(("_$s7SwiftUI4ViewPAAE3fooyyF".into(), "SwiftUI".into()))
        );
        // the runtime's host path, as Sable's log has it
        std::fs::write(
            &log,
            "[sabled] launch dev.x: /a/X\ndyld[7]: Symbol not found: _$s7SwiftUI4TexuV\n  Expected in:     <BC> /lab/apple/runtime/RuntimeRoot/System/Library/Frameworks/SwiftUI.framework/SwiftUI\n",
        )
        .unwrap();
        assert_eq!(
            super::missing_symbol(&log, &app).map(|x| x.1),
            Some("SwiftUI".into())
        );
        // without "Expected in", the module from the mangled name
        std::fs::write(
            &log,
            "[sabled] launch dev.x: /a/X\ndyld[7]: Symbol not found: _$s7SwiftUI4TexuV4fontyAcA4FontVSgF\n[sabled] dev.x exited: exit 125\n",
        )
        .unwrap();
        assert_eq!(
            super::missing_symbol(&log, &app).map(|x| x.1),
            Some("SwiftUI".into())
        );
        // a framework the app ships itself is the app's problem
        std::fs::create_dir_all(app.join("Frameworks/SwiftUI.framework")).unwrap();
        assert_eq!(super::missing_symbol(&log, &app), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod diagnosis_tests {
    #[test]
    fn leads_with_the_app_lines_and_the_failure() {
        let dir = std::env::temp_dir().join(format!("sable-diag-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("app.log");
        std::fs::write(
            &log,
            "[sabled] launch old\nold line\n[sabled] launch dev.x: /a/X (real iOS runtime)\n[sable-agent] loaded at 333 ms\n\
             forecast: configuration error: ForecastServer is missing from Info.plist\n\
             X/X.swift:16: Fatal error: ForecastServer is not configured\n\
             [sable 7] unimplemented mach -11 (_kernelrpc_mach_vm_purgable_control_trap)\n\
             [sable 7] guest signal 5 code 1 at pc=0x1\nx0=0x1 x1=0x2\n  frame 0x10000397c (X+0x397c)\n[sabled] dev.x exited: exit 133\n",
        )
        .unwrap();
        let d = super::log_diagnosis(&log);
        assert_eq!(
            d,
            "What failed:\nforecast: configuration error: ForecastServer is missing from Info.plist\n\
             X/X.swift:16: Fatal error: ForecastServer is not configured\n[sable 7] guest signal 5 code 1 at pc=0x1\n\
             Last lines:\n[sabled] launch dev.x: /a/X (real iOS runtime)\n[sabled] dev.x exited: exit 133"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tap_marker_tests {
    use super::decode_tap_marker;

    #[test]
    fn decodes_only_opaque_black_and_white_cells_with_the_guard() {
        let code = 0xa7_8000_00d1_u64;
        for scale in 1..=4 {
            let mut row = Vec::new();
            for shift in (0..40).rev() {
                let value = if code & (1 << shift) != 0 { 255 } else { 0 };
                for _ in 0..scale {
                    row.extend([value, value, value, 255]);
                }
            }
            assert_eq!(decode_tap_marker(&row, scale), Some(0x8000_00d1));
            let center = 4 * (scale / 2);
            row[center + 3] = 254;
            assert_eq!(decode_tap_marker(&row, scale), None);
            row[center..center + 4].copy_from_slice(&[0, 0, 0, 255]);
            assert_eq!(decode_tap_marker(&row, scale), None);
        }
    }
}
