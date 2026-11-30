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
const RING_SLOTS: u32 = 4;

#[cfg(target_os = "macos")]
type ModeT = u16;
#[cfg(not(target_os = "macos"))]
type ModeT = u32;
unsafe extern "C" {
    fn mkfifo(path: *const std::ffi::c_char, mode: ModeT) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}
const SIGTERM: i32 = 15;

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
    pub bgra: Vec<u8>,
}

#[derive(Default)]
struct Progress {
    frames: u64,
    exited: Option<String>,
}

pub struct Instance {
    pub bundle_id: String,
    pub pid: u32,
    pub started: SystemTime,
    pub backend: &'static str,
    pub log: PathBuf,
    child: Mutex<Option<Child>>,
    input: Option<Mutex<File>>,
    ring: std::sync::OnceLock<(File, PathBuf)>,
    progress: Mutex<Progress>,
    changed: Condvar,
    events: Mutex<u64>,
    /// Set when sabled stops the app (terminate, relaunch, shutdown).
    stopping: std::sync::atomic::AtomicBool,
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

impl Instance {
    pub fn launch_profile(bundle_id: &str, p: ProfileLaunch) -> Result<Arc<Instance>, String> {
        std::fs::create_dir_all(p.run_dir).map_err(|e| e.to_string())?;
        let frames = p.run_dir.join("frames");
        std::fs::create_dir_all(&frames).map_err(|e| e.to_string())?;
        let input_path = p.run_dir.join("input.fifo");
        let notify_path = p.run_dir.join("notify.fifo");
        make_fifo(&input_path)?;
        make_fifo(&notify_path)?;
        let input = open_fifo(&input_path)?;
        let notify = open_fifo(&notify_path)?;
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
            .arg(&input_path)
            .arg("--frames")
            .arg(&frames)
            .arg("--frame-ring")
            .arg(&p.ring_path)
            .arg("--frame-notify")
            .arg(&notify_path)
            .arg("--frame-slots")
            .arg(RING_SLOTS.to_string());
        let (out, err) = log_files(p.log)?;
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .open(p.log)
            .map_err(|e| e.to_string())?;
        let _ = writeln!(
            log,
            "[sabled] launch {bundle_id}: {} (engine {})",
            p.executable.display(),
            p.engine
        );
        let child = cmd
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("spawn {}: {e}", p.engine_bin.display()))?;
        let pid = child.id();
        // The ring file is created by the engine; open it once it exists.
        let deadline = Instant::now() + Duration::from_secs(20);
        let instance = Arc::new(Instance {
            bundle_id: bundle_id.to_string(),
            pid,
            started: SystemTime::now(),
            backend: "profile",
            log: p.log.to_path_buf(),
            child: Mutex::new(Some(child)),
            input: Some(Mutex::new(input)),
            ring: std::sync::OnceLock::new(),
            progress: Mutex::new(Progress::default()),
            changed: Condvar::new(),
            events: Mutex::new(0),
            stopping: std::sync::atomic::AtomicBool::new(false),
        });
        let notify_writer = notify.try_clone().map_err(|e| e.to_string())?;
        Self::spawn_waiter(&instance, Some(notify_writer));
        // Frames: each notify line is "n slot [sha]"; "exit" is our sentinel.
        let reader = Arc::clone(&instance);
        std::thread::spawn(move || {
            for line in BufReader::new(notify).lines() {
                let Ok(line) = line else { break };
                if line == "exit" {
                    break;
                }
                if let Some(n) = line.split(' ').next().and_then(|n| n.parse::<u64>().ok()) {
                    let mut p = reader.progress.lock().unwrap();
                    p.frames = p.frames.max(n);
                    reader.changed.notify_all();
                }
            }
        });
        loop {
            if let Ok(file) = File::open(&p.ring_path)
                && file.metadata().map(|m| m.len()).unwrap_or(0) >= RING_HEADER
            {
                let _ = instance.ring.set((file, p.ring_path.clone()));
                break;
            }
            if instance.progress.lock().unwrap().exited.is_some() || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(instance)
    }

    pub fn launch_sim(bundle_id: &str, s: SimLaunch) -> Result<Arc<Instance>, String> {
        std::fs::create_dir_all(s.home).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(s.cache).map_err(|e| e.to_string())?;
        let (out, err) = log_files(s.log)?;
        if let Ok(mut log) = std::fs::OpenOptions::new().append(true).open(s.log) {
            let _ = writeln!(
                log,
                "[sabled] launch {bundle_id}: {} (real iOS runtime at {})",
                s.executable.display(),
                s.root.display()
            );
        }
        let mut cmd = Command::new(s.engine_bin);
        cmd.arg("sim")
            .arg("--root")
            .arg(s.root)
            .arg(s.executable)
            .env("SABLE_SIM_HOST_LIBS", s.host_libs)
            .env("SABLE_SIM_CACHE", s.cache)
            .env("SABLE_SIM_HOME", s.home);
        if let Some(d) = s.dyld_cache {
            cmd.env("SABLE_SIM_DYLD_CACHE", d);
        }
        for (k, v) in &s.env {
            cmd.env(k, v);
        }
        let child = cmd
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("spawn {}: {e}", s.engine_bin.display()))?;
        let instance = Arc::new(Instance {
            bundle_id: bundle_id.to_string(),
            pid: child.id(),
            started: SystemTime::now(),
            backend: "ios-simulator",
            log: s.log.to_path_buf(),
            child: Mutex::new(Some(child)),
            input: None,
            ring: std::sync::OnceLock::new(),
            progress: Mutex::new(Progress::default()),
            changed: Condvar::new(),
            events: Mutex::new(0),
            stopping: std::sync::atomic::AtomicBool::new(false),
        });
        Self::spawn_waiter(&instance, None);
        Ok(instance)
    }

    fn spawn_waiter(instance: &Arc<Instance>, mut sentinel: Option<File>) {
        let me = Arc::clone(instance);
        std::thread::spawn(move || {
            let status = loop {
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

    pub fn frames(&self) -> u64 {
        self.progress.lock().unwrap().frames
    }
    pub fn exited(&self) -> Option<String> {
        self.progress.lock().unwrap().exited.clone()
    }
    pub fn has_frames(&self) -> bool {
        self.ring.get().is_some()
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
        let (file, _) = self.ring.get().ok_or("this app has no frame ring")?;
        for _ in 0..8 {
            let n = self.frames();
            if n == 0 {
                return Err("the app has not presented a frame yet".into());
            }
            let slot = (n - 1) % RING_SLOTS as u64;
            let size = PROFILE_WIDTH * PROFILE_HEIGHT * 4;
            let header_at = 64 + 8 * slot;
            let mut tag = [0u8; 8];
            file.read_exact_at(&mut tag, header_at)
                .map_err(|e| e.to_string())?;
            let before = u64::from_le_bytes(tag);
            let mut bgra = vec![0u8; size];
            file.read_exact_at(&mut bgra, RING_HEADER + slot * size as u64)
                .map_err(|e| e.to_string())?;
            file.read_exact_at(&mut tag, header_at)
                .map_err(|e| e.to_string())?;
            if before == u64::from_le_bytes(tag) && before >= n {
                return Ok(Frame {
                    number: before,
                    width: PROFILE_WIDTH,
                    height: PROFILE_HEIGHT,
                    scale: 1,
                    bgra,
                });
            }
        }
        Err("frame ring kept changing while reading".into())
    }

    /// Send JSON-lines input events.
    pub fn send_events(&self, lines: &[String]) -> Result<(), String> {
        let input = self
            .input
            .as_ref()
            .ok_or("this app takes no input events")?;
        if let Some(status) = self.exited() {
            return Err(format!("the app is not running ({status})"));
        }
        let mut f = input.lock().unwrap();
        for line in lines {
            f.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
            f.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        *self.events.lock().unwrap() += lines.len() as u64;
        Ok(())
    }

    /// Ask the app to quit (profile: the quit event; otherwise SIGTERM), then
    /// SIGKILL after `grace`.
    pub fn terminate(&self, grace: Duration) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if self.exited().is_none() {
            if let Some(input) = &self.input {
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
        if let Some((_, path)) = self.ring.get() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn describe_status(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(0), _) => "exit 0".into(),
        (Some(125), _) => "exit 125: Sable rejected the app".into(),
        (Some(c), _) => format!("exit {c}"),
        (None, Some(s)) => format!("killed by signal {s}"),
        _ => "unknown".into(),
    }
}

/// Last non-empty lines of a log, for error messages.
pub fn log_tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}
