//! What a real-runtime process (`sable sim`) may touch, from its own
//! configuration.
//!
//! Read-only: the runtime root, the app bundle, the host libraries, the
//! agent, the device type. Read-write: the data container (SABLE_SIM_HOME),
//! the patch cache (SABLE_SIM_CACHE), the directories of the frame ring,
//! notify FIFO, input FIFO and frames, and the profile/inventory outputs.
//!
//! A zygote template serves launches whose per-launch files it cannot know
//! yet, so it also allows SABLE_SANDBOX_LAUNCH_ROOT (set by the client: by
//! default the parent of the first launch's directory). Each forked child
//! then adds a layer for exactly its own files (`child`).

use super::{Role, Spec};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static RANGES: Mutex<Option<Vec<(u64, u64)>>> = Mutex::new(None);

/// Before the first guest image is mapped: remember which executable
/// mappings are the host's.
pub fn snapshot() {
    *RANGES.lock().unwrap() = Some(super::host_exec_ranges());
}

/// The bundle that holds an executable: `X.app` for `X.app/X`, else its
/// directory.
pub fn bundle_of(exe: &Path) -> PathBuf {
    let mut p = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    for a in exe.ancestors() {
        if a.extension().is_some_and(|e| e == "app") {
            p = a.to_path_buf();
            break;
        }
    }
    p
}

/// The launch's own files: the ring (created empty here if it does not
/// exist yet, so Landlock can name the file itself: rings share /dev/shm),
/// the notify and input FIFOs, and the frames directory.
fn launch_paths() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut files, mut dirs) = (vec![], vec![]);
    let g = crate::darwin::agent::OPTIONS.lock().unwrap();
    if let Some(o) = g.as_ref() {
        if let Some(r) = &o.ring {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(r);
            files.push(r.into());
        }
        for p in [&o.notify, &o.input].into_iter().flatten() {
            files.push(p.into());
        }
        if let Some(f) = &o.frames {
            let _ = std::fs::create_dir_all(f);
            dirs.push(f.into());
        }
    }
    (files, dirs)
}

/// Read-only grants from the environment. These variables are the
/// operator's (sabled's own environment and fixed keys): they must never
/// come from a per-launch API field. If sabled ever takes launch
/// environment from clients, it has to refuse SIMCTL_CHILD_DYLD_* and
/// SABLE_SIM_*.
fn ro_paths(exe: &Path) -> Vec<PathBuf> {
    let mut ro = vec![bundle_of(exe)];
    if let Some(images) = std::env::var_os("SABLE_DAEMON_IMAGES") {
        let images = PathBuf::from(images);
        if !too_wide(&images) {
            ro.push(images);
        }
    }
    for k in [
        "SABLE_SIM_HOST_LIBS",
        "SABLE_SIM_DYLD_CACHE",
        "SIMCTL_CHILD_SIMULATOR_CAPABILITIES",
        "SIMCTL_CHILD_DYLD_INSERT_LIBRARIES",
        // directories the caller hands the guest's dyld (xctest's XCTest
        // frameworks from Xcode's platform: tests/kernel.rs)
        "SIMCTL_CHILD_DYLD_FRAMEWORK_PATH",
        "SIMCTL_CHILD_DYLD_LIBRARY_PATH",
    ] {
        if let Ok(v) = std::env::var(k) {
            for p in v.split(':').filter(|p| !p.is_empty()) {
                let p = Path::new(p);
                // capabilities.plist: the whole .simdevicetype bundle
                let grant = if k.ends_with("CAPABILITIES")
                    && let Some(dt) = p.ancestors().nth(3)
                {
                    dt.to_path_buf()
                } else {
                    p.to_path_buf()
                };
                if too_wide(&grant) {
                    crate::darwin::log(&format!(
                        "sandbox: not granting {} from {k}: it is / or contains Sable's own data",
                        grant.display()
                    ));
                    continue;
                }
                ro.push(grant);
            }
        }
    }
    ro
}

/// A grant that would expose the whole host or Sable's own state: "/" or an
/// ancestor of $SABLE_HOME or SABLE_SIM_HOME (a stray "/" in a dyld path).
fn too_wide(p: &Path) -> bool {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if c == Path::new("/") {
        return true;
    }
    ["SABLE_HOME", "SABLE_SIM_HOME"].iter().any(|k| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .map(|h| std::fs::canonicalize(&h).unwrap_or(h))
            .is_some_and(|h| h.starts_with(&c))
    })
}

fn home() -> PathBuf {
    std::env::var("SABLE_SIM_HOME")
        .unwrap_or_else(|_| "/tmp/sable-sim-home".into())
        .into()
}

/// Just before the first guest instruction.
pub fn confine(root: &str, exe: &str) -> Result<(), String> {
    let template = crate::darwin::zygote::serving();
    let mut s = Spec::new(if template { Role::Template } else { Role::Sim });
    // xjit (x86_64): guest calls never reach the kernel, so no IP test;
    // every syscall is the host's and meets the allowlist. The code cache
    // must exist before the sandbox.
    #[cfg(target_arch = "x86_64")]
    {
        let _ = crate::darwin::trap::jit();
        super::profile::install_refusal_handler()?;
        s.seal = RANGES.lock().unwrap().clone();
    }
    #[cfg(target_arch = "aarch64")]
    {
        s.host_ranges = RANGES.lock().unwrap().clone();
    }
    s.ro(root);
    let ro = ro_paths(Path::new(exe));
    for p in &ro {
        s.ro(p.clone());
    }
    super::set_narrow_ro(ro);
    s.rw(home());
    if let Ok(c) = std::env::var("SABLE_SIM_CACHE") {
        s.rw(c);
    }
    let (files, dirs) = launch_paths();
    s.rw_files.extend(files);
    for p in dirs {
        s.rw(p);
    }
    for k in ["SABLE_PROFILE", "SABLE_INVENTORY"] {
        if let Ok(v) = std::env::var(k) {
            s.rw_parent(v);
        }
    }
    if template {
        if let Some(sock) = crate::darwin::zygote::SERVE.lock().unwrap().clone() {
            s.rw_parent(sock);
        }
        // one or more roots, ':'-separated (sabled: the devices directory
        // and its /dev/shm ring directory)
        if let Ok(r) = std::env::var("SABLE_SANDBOX_LAUNCH_ROOT") {
            for p in r.split(':').filter(|p| !p.is_empty()) {
                s.rw(p);
            }
        }
    }
    // Sable's own host libraries are sealed memfds made on first use; make
    // them now, while memfd_create is still allowed.
    crate::darwin::hostlibs::prepare();
    crate::darwin::prof::mark("sandbox: confining");
    let report = super::apply(&s)?;
    crate::darwin::prof::mark("sandbox: confined");
    crate::darwin::log(&report.summary());
    Ok(())
}

/// In a forked zygote child, once its launch options are known.
pub fn child() -> Result<(), String> {
    let (files, mut rw) = launch_paths();
    rw.push(home());
    if let Ok(c) = std::env::var("SABLE_SIM_CACHE") {
        rw.push(c.into());
    }
    for k in ["SABLE_PROFILE", "SABLE_INVENTORY"] {
        if let Ok(v) = std::env::var(k)
            && let Some(d) = Path::new(&v).parent()
        {
            rw.push(d.to_path_buf());
        }
    }
    crate::darwin::prof::mark("sandbox: narrowing");
    let s = super::narrow_child(&rw, &files)?;
    crate::darwin::prof::mark("sandbox: narrowed");
    crate::darwin::log(&format!("sandbox (zygote child): {s}"));
    Ok(())
}

/// For the zygote client: the launch root a new template should allow.
pub fn launch_root(launch: &[(String, String)]) -> Option<String> {
    if let Ok(r) = std::env::var("SABLE_SANDBOX_LAUNCH_ROOT") {
        return Some(r);
    }
    let dirs: Vec<PathBuf> = launch
        .iter()
        .filter(|(k, _)| matches!(k.as_str(), "ring" | "notify" | "input" | "frames"))
        .filter_map(|(_, v)| Path::new(v).parent().map(Path::to_path_buf))
        .collect();
    let first = dirs.first()?;
    // the launch's directory is per launch; its parent holds the next ones,
    // unless that is a directory other apps share
    let parent = first.parent().unwrap_or(first);
    let shared = ["/", "/tmp", "/var/tmp", "/dev", "/dev/shm", "/run", "/home"];
    let root = if shared.iter().any(|s| parent == Path::new(s)) {
        first
    } else {
        parent
    };
    Some(root.to_string_lossy().into_owned())
}
