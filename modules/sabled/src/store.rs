//! Where Sable keeps things on the host, and how it finds its own parts.
//!
//! `$SABLE_HOME` (default `~/.sable`):
//!   sabled.json            address and pid of the running daemon
//!   token                  bearer token when the daemon listens beyond loopback
//!   sabled.log             daemon log when the CLI starts it in the background
//!   apple/                 imported Apple runtimes and SDKs (never shipped by Sable; see apple.rs)
//!   devices/<id>/          device.json, apps/<bundle-id>.app, data/, logs/, run/
use crate::json::Json;
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 7480;
pub const PROFILE_RUNTIME: &str = "sable-profile";

#[derive(Clone)]
pub struct Paths {
    pub home: PathBuf,
}
impl Paths {
    pub fn from_env() -> Paths {
        let home = std::env::var_os("SABLE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let h = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| "/tmp".into());
                h.join(".sable")
            });
        Paths { home }
    }
    /// Imported iOS runtimes: see [`crate::apple`] for the shared store.
    pub fn runtimes(&self) -> PathBuf {
        crate::apple::runtimes_dir(self)
    }
    pub fn devices(&self) -> PathBuf {
        self.home.join("devices")
    }
    pub fn device(&self, id: &str) -> PathBuf {
        self.devices().join(id)
    }
    /// Where real-runtime launches fork from parked templates
    /// (`sable sim --zygote`), or None when SABLE_ZYGOTE=0 or not on Linux.
    /// A template's socket is `DIR/<16 hex>.sock` and Unix socket paths are
    /// short, so a long SABLE_HOME uses a directory under /tmp instead.
    pub fn zygote(&self) -> Option<PathBuf> {
        if !cfg!(target_os = "linux") || std::env::var("SABLE_ZYGOTE").as_deref() == Ok("0") {
            return None;
        }
        let d = self.home.join("zygote");
        if d.as_os_str().len() + 22 < 104 {
            return Some(d);
        }
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata(&self.home).map_or(0, |m| m.uid());
        let mut h: u64 = 0xcbf29ce484222325;
        for b in self.home.as_os_str().as_encoded_bytes() {
            h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
        }
        Some(PathBuf::from(format!(
            "/tmp/sable-zygote-{uid}-{:08x}",
            h as u32
        )))
    }
    pub fn state_file(&self) -> PathBuf {
        self.home.join("sabled.json")
    }
    pub fn token_file(&self) -> PathBuf {
        self.home.join("token")
    }
    pub fn log_file(&self) -> PathBuf {
        self.home.join("sabled.log")
    }
    pub fn ensure(&self) -> Result<(), String> {
        for d in [
            self.home.clone(),
            self.runtimes(),
            crate::apple::sdks_dir(self),
            self.devices(),
        ] {
            std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        Ok(())
    }
}

/// `bytes` random bytes from the kernel, as hex. Fails when /dev/urandom can't
/// be read: there is no guessable fallback (time, pid), because these values
/// become bearer tokens.
pub fn try_random_hex(bytes: usize) -> Result<String, String> {
    random_hex_from(Path::new("/dev/urandom"), bytes)
}

fn random_hex_from(source: &Path, bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    std::fs::File::open(source)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut buf))
        .map_err(|e| format!("reading random bytes from {}: {e}", source.display()))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Random hex for names and ids. Panics, rather than returning a predictable
/// value, when the kernel's random source can't be read.
pub fn random_hex(bytes: usize) -> String {
    try_random_hex(bytes).unwrap_or_else(|e| panic!("no random source: {e}"))
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn read_json(path: &Path) -> Result<Json, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Json::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn write_json(path: &Path, value: &Json) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, value.pretty() + "\n").map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

/// The engine binary (`sable`): $SABLE_ENGINE_BIN, else next to this binary,
/// else (in test binaries under target/*/deps) one directory up, else PATH.
pub fn engine_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("SABLE_ENGINE_BIN") {
        return p.into();
    }
    if let Some(dir) = exe_dir() {
        for d in [dir.clone(), dir.join("..")] {
            let p = d.join("sable");
            if p.is_file() {
                return p;
            }
        }
    }
    "sable".into()
}

/// Sable's original UI-profile providers (UIKit, Foundation, libobjc,
/// libSystem dylibs built from this repository's own sources).
pub fn profile_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("SABLE_PROFILE_DIR") {
        candidates.push(p.into());
    }
    if let Some(dir) = exe_dir() {
        candidates.push(dir.join("../share/sable/profile"));
        candidates.push(dir.join("../../modules/sable/fixtures/bin/firstframe"));
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../sable/fixtures/bin/firstframe"));
    candidates
        .into_iter()
        .find(|d| d.join("UIKit.dylib").is_file() && d.join("libSystem.dylib").is_file())
        .map(|d| d.canonicalize().unwrap_or(d))
}

/// Example apps shipped with Sable (FirstFrame built SDK-free from our source).
pub fn examples_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = exe_dir() {
        candidates.push(dir.join("../share/sable/examples"));
    }
    candidates
        .into_iter()
        .find(|d| d.is_dir())
        .map(|d| d.canonicalize().unwrap_or(d))
}

pub const ENGINES: &[&str] = &["interp", "jit", "native"];

/// Engines this host can run.
pub fn host_engines() -> Vec<&'static str> {
    let mut e = vec!["interp"];
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        e.push("jit");
    }
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        e.push("native");
    }
    e
}

pub fn default_engine() -> &'static str {
    if let Ok(e) = std::env::var("SABLE_ENGINE")
        && let Some(found) = ENGINES.iter().find(|x| **x == e)
    {
        return found;
    }
    host_engines().last().unwrap()
}

pub fn sim_backend_available() -> bool {
    cfg!(all(target_os = "linux", target_arch = "aarch64"))
}

pub fn default_addr() -> String {
    std::env::var("SABLE_ADDR").unwrap_or_else(|_| format!("127.0.0.1:{DEFAULT_PORT}"))
}

pub fn host_json() -> Json {
    Json::obj()
        .set("os", std::env::consts::OS)
        .set("arch", std::env::consts::ARCH)
        .set("engines", host_engines())
        .set("default_engine", default_engine())
}

/// Copy a tree, preserving symlinks and permissions. `skip` filters top-level names.
pub fn copy_tree(src: &Path, dst: &Path, skip: &dyn Fn(&Path) -> bool) -> Result<u64, String> {
    copy_tree_with(src, dst, skip, None)
}

/// Like [`copy_tree`], but paths this user may not read are recorded in
/// `unreadable` and skipped instead of failing the copy (an Apple runtime holds
/// a few root-only directories under private/var that apps never need).
pub fn copy_tree_lenient(
    src: &Path,
    dst: &Path,
    skip: &dyn Fn(&Path) -> bool,
    unreadable: &mut Vec<PathBuf>,
) -> Result<u64, String> {
    copy_tree_with(src, dst, skip, Some(unreadable))
}

fn copy_tree_with(
    src: &Path,
    dst: &Path,
    skip: &dyn Fn(&Path) -> bool,
    mut unreadable: Option<&mut Vec<PathBuf>>,
) -> Result<u64, String> {
    let denied = |e: &std::io::Error| e.kind() == std::io::ErrorKind::PermissionDenied;
    let mut bytes = 0u64;
    let meta = std::fs::symlink_metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(src).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(dst);
        std::os::unix::fs::symlink(target, dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    } else if meta.is_dir() {
        let entries = match std::fs::read_dir(src) {
            Ok(e) => e,
            Err(e) if denied(&e) && unreadable.is_some() => {
                unreadable.as_mut().unwrap().push(src.to_path_buf());
                return Ok(0);
            }
            Err(e) => return Err(format!("{}: {e}", src.display())),
        };
        std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if skip(&path) {
                continue;
            }
            bytes += copy_tree_with(
                &path,
                &dst.join(entry.file_name()),
                skip,
                unreadable.as_deref_mut(),
            )?;
        }
    } else {
        match std::fs::copy(src, dst) {
            Ok(n) => bytes += n,
            Err(e) if denied(&e) && unreadable.is_some() => {
                unreadable.as_mut().unwrap().push(src.to_path_buf());
            }
            Err(e) => return Err(format!("{} -> {}: {e}", src.display(), dst.display())),
        }
    }
    Ok(bytes)
}

/// Sable's docs: installed under share/sable/docs, else this source tree.
pub fn docs_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = exe_dir() {
        candidates.push(dir.join("../share/sable/docs"));
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    candidates
        .into_iter()
        .find(|d| d.join("AGENTS.md").is_file())
        .map(|d| d.canonicalize().unwrap_or(d))
}

/// Doc names: AGENTS, llms, and every docs/*.md stem.
pub fn doc_names(dir: &Path) -> Vec<String> {
    let mut names = vec!["AGENTS".to_string(), "llms".to_string()];
    if let Ok(entries) = std::fs::read_dir(dir.join("docs")) {
        let mut more: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".md"))
                    .map(str::to_string)
            })
            .collect();
        more.sort();
        names.extend(more);
    }
    names
}

pub fn doc_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.trim_end_matches(".md").trim_end_matches(".txt");
    let candidates = match name.to_ascii_lowercase().as_str() {
        "agents" => vec![dir.join("AGENTS.md")],
        "llms" => vec![dir.join("llms.txt")],
        lower => vec![
            dir.join("docs").join(format!("{lower}.md")),
            dir.join("docs").join(format!("{name}.md")),
        ],
    };
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod random_tests {
    use super::*;

    #[test]
    fn random_hex_fails_closed_without_a_source() {
        let missing = Path::new("/nonexistent/sable-urandom");
        assert!(random_hex_from(missing, 16).is_err());
        // A source that runs dry is a failure too, never a short or padded value.
        let empty = std::env::temp_dir().join(format!("sable-empty-{}", std::process::id()));
        std::fs::write(&empty, b"").unwrap();
        assert!(random_hex_from(&empty, 16).is_err());
        let _ = std::fs::remove_file(&empty);
    }

    #[test]
    fn random_hex_reads_the_kernel() {
        let a = try_random_hex(16).unwrap();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(a, try_random_hex(16).unwrap());
    }
}
