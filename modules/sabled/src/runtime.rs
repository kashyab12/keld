//! Runtimes a device can run on.
//!
//! `sable-profile` is built in: Sable's own original UIKit/Foundation/libobjc/
//! libSystem providers (the FirstFrame UI profile). It runs on every host.
//!
//! An `ios-simulator` runtime is Apple's iOS Simulator runtime (dyld_sim and the
//! simulator shared cache) plus three macOS host libraries. Sable never ships
//! these: `sable runtime import` copies them from files the user already has
//! into `$SABLE_HOME/runtimes/<id>` (or records where they are, `--reference`).
use crate::error::ApiError;
use crate::json::Json;
use crate::store::{self, PROFILE_RUNTIME, Paths};
use std::path::{Path, PathBuf};

pub use crate::apple::LICENSE_NOTICE;

pub const HOST_LIBS: [&str; 3] = [
    "libsystem_kernel.dylib",
    "libsystem_platform.dylib",
    "libsystem_pthread.dylib",
];

const CACHE_FILE: &str = "dyld_sim_shared_cache_arm64";
const SHIPPED_CACHE: &str = "System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64";
const CORESIM_CACHES: &str = "/Library/Developer/CoreSimulator/Caches/dyld";

/// iOS 26 and earlier runtimes ship no dyld shared cache: CoreSimulator builds
/// one on the Mac when a device first boots, at
/// `/Library/Developer/CoreSimulator/Caches/dyld/<macOS build>/<runtime id>.<build>/`.
/// Returns the directory to use: the one given, or on a Mac the one
/// CoreSimulator built for this build. None when the runtime ships its own.
fn find_dyld_cache(
    root: &Path,
    given: Option<&Path>,
    build: &str,
) -> Result<Option<PathBuf>, String> {
    if let Some(d) = given {
        if d.join(CACHE_FILE).is_file() {
            return Ok(Some(d.to_path_buf()));
        }
        return Err(format!("{}: no {CACHE_FILE} there", d.display()));
    }
    if root.join(SHIPPED_CACHE).is_file() {
        return Ok(None);
    }
    let suffix = format!(".{build}");
    let mut found = None;
    for host in std::fs::read_dir(CORESIM_CACHES)
        .into_iter()
        .flatten()
        .flatten()
    {
        for rt in std::fs::read_dir(host.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let p = rt.path();
            if p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(&suffix))
                && p.join(CACHE_FILE).is_file()
            {
                found = Some(p);
            }
        }
    }
    Ok(found)
}

pub struct ImportOptions {
    pub path: PathBuf,
    pub reference: bool,
    pub host_libs: Option<PathBuf>,
    /// The Mac-built dyld shared cache for runtimes that ship none (iOS 26
    /// and earlier); found under CoreSimulator's cache directory on a Mac.
    pub dyld_cache: Option<PathBuf>,
    pub accept_license: bool,
    pub with_apps: bool,
    /// Sable's agent dylib (modules/sable/agent, built for the simulator):
    /// it gives real-runtime apps a scene, frames and input.
    pub agent: Option<PathBuf>,
    /// A CoreSimulator device type (NAME.simdevicetype): screen and MobileGestalt answers.
    pub device_type: Option<PathBuf>,
}

/// Built-in profile runtime plus every imported runtime.
pub fn list(paths: &Paths) -> Vec<Json> {
    let mut out = vec![profile_json()];
    if let Ok(entries) = std::fs::read_dir(paths.runtimes()) {
        let mut ids: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        ids.sort();
        for dir in ids {
            if let Ok(mut r) = store::read_json(&dir.join("runtime.json")) {
                let complete = check(&r).is_ok();
                r = r.set("ready", complete);
                if let Err(why) = check(&r) {
                    r = r.set("problem", why);
                }
                out.push(r);
            }
        }
    }
    out
}

pub fn profile_json() -> Json {
    let dir = store::profile_dir();
    Json::obj()
        .set("id", PROFILE_RUNTIME)
        .set("kind", "profile")
        .set(
            "description",
            "Sable's original UIKit subset (the FirstFrame UI profile): 390x844 points, scale 1, touch began/ended. No Apple code.",
        )
        .set("ready", dir.is_some())
        .set("providers", dir.map(|d| d.display().to_string()))
        .set("hosts", "any (interp); jit on Linux x86_64; native on Linux arm64")
}

pub fn get(paths: &Paths, id: &str) -> Option<Json> {
    list(paths).into_iter().find(|r| r.str("id") == Some(id))
}

/// Ready to launch apps? Returns the reason when not.
pub fn check(runtime: &Json) -> Result<(), String> {
    if runtime.str("kind") == Some("profile") {
        return store::profile_dir().map(|_| ()).ok_or_else(|| {
            "Sable's profile providers were not found (set SABLE_PROFILE_DIR)".into()
        });
    }
    let root = Path::new(runtime.str("root").unwrap_or(""));
    if !root.join("usr/lib/dyld_sim").is_file() {
        return Err(format!("{} has no usr/lib/dyld_sim", root.display()));
    }
    if !root.join(SHIPPED_CACHE).is_file()
        && !runtime
            .str("dyld_cache")
            .is_some_and(|d| Path::new(d).join(CACHE_FILE).is_file())
    {
        return Err(format!(
            "iOS {} ships no dyld shared cache; re-import with --dyld-cache DIR (on the Mac that built it: {}/*/*.{})",
            runtime.str("version").unwrap_or("?"),
            CORESIM_CACHES,
            runtime.str("build").unwrap_or("?")
        ));
    }
    let libs = Path::new(runtime.str("host_libs").unwrap_or(""));
    for lib in HOST_LIBS {
        if !libs.join(lib).is_file() {
            return Err(format!(
                "host library {lib} is missing (re-import with --host-libs DIR containing {})",
                HOST_LIBS.join(", ")
            ));
        }
    }
    Ok(())
}

fn find_simruntime(dir: &Path) -> Option<PathBuf> {
    let runtimes = dir.join("Contents/Developer/Platforms/iPhoneOS.platform/Library/Developer/CoreSimulator/Profiles/Runtimes");
    let mut found: Vec<PathBuf> = std::fs::read_dir(runtimes)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "simruntime"))
        .collect();
    found.sort();
    found.pop()
}

/// Resolve what the user pointed at to a RuntimeRoot directory.
fn resolve_root(path: &Path, work: &Path) -> Result<(PathBuf, String), ApiError> {
    let path = crate::apple::xcode_app(path, work)?.unwrap_or_else(|| path.to_path_buf());
    if path.join("usr/lib/dyld_sim").is_file() {
        return Ok((path, "RuntimeRoot".into()));
    }
    if path
        .join("Contents/Resources/RuntimeRoot/usr/lib/dyld_sim")
        .is_file()
    {
        return Ok((
            path.join("Contents/Resources/RuntimeRoot"),
            "simruntime".into(),
        ));
    }
    if path.join("Contents/Developer").is_dir() {
        if let Some(rt) = find_simruntime(&path) {
            return Ok((
                rt.join("Contents/Resources/RuntimeRoot"),
                "Xcode.app".into(),
            ));
        }
        return Err(ApiError::invalid(format!(
            "{} does not bundle an iOS Simulator runtime (Xcode 15 and later download it separately). \
             Download it (`xcodebuild -downloadPlatform iOS`), then import the installed .simruntime: \
             `xcrun simctl list runtimes -j` prints its bundlePath.",
            path.display()
        )));
    }
    if path.extension().is_some_and(|e| e == "dmg") {
        return Err(ApiError::not_supported(
            "importing a runtime .dmg directly is not supported yet: mount it (macOS: hdiutil attach) and import the .simruntime inside",
        ));
    }
    Err(ApiError::invalid(format!(
        "{} is not an iOS Simulator runtime: expected a .simruntime bundle, its RuntimeRoot, an Xcode.app or an Xcode .xip",
        path.display()
    )))
}

pub fn import(paths: &Paths, o: &ImportOptions) -> Result<Json, ApiError> {
    crate::apple::require_license(paths, o.accept_license)?;
    paths.ensure().map_err(ApiError::internal)?;
    let work = crate::apple::Scratch::new(paths)?;
    import_inner(paths, o, &work.0)
}

fn import_inner(paths: &Paths, o: &ImportOptions, work: &Path) -> Result<Json, ApiError> {
    let source = o
        .path
        .canonicalize()
        .map_err(|e| ApiError::invalid(format!("{}: {e}", o.path.display())))?;
    let is_xip = source.extension().is_some_and(|e| e == "xip");
    if is_xip && o.reference {
        return Err(ApiError::invalid(
            "--reference needs a directory; a .xip is extracted into the store",
        )
        .hint(
            "drop --reference, or expand the .xip yourself and import the .simruntime by reference",
        ));
    }
    // A .xip streams straight into scratch, keeping only the runtime's RuntimeRoot.
    let mut extracted = None;
    let (root, form) = if is_xip {
        let chosen = std::cell::RefCell::new(None::<String>);
        let with_apps = o.with_apps;
        let select = |p: &str| runtime_member(p, with_apps, &chosen);
        eprintln!(
            "extracting the iOS runtime from {} (only RuntimeRoot is written)",
            source.display()
        );
        let (scratch, stats) = crate::apple::extract_xip(paths, &source, &select)?;
        if stats.written_files == 0 {
            return Err(ApiError::invalid(format!(
                "{} holds no iOS Simulator runtime: Xcode 15 and later ship it separately",
                source.display()
            ))
            .hint("on a Mac: `xcodebuild -downloadPlatform iOS`, then import the installed .simruntime (`xcrun simctl list runtimes -j` prints its bundlePath)"));
        }
        let root = scratch.0.clone();
        extracted = Some((scratch, stats.written_bytes));
        (root, "xip".to_string())
    } else {
        resolve_root(&source, work)?
    };
    let version_plist = root.join("System/Library/CoreServices/SystemVersion.plist");
    let version = std::fs::read(&version_plist)
        .map_err(|e| e.to_string())
        .and_then(|b| crate::plist::parse(&b))
        .map_err(|e| ApiError::invalid(format!("{}: {e}", version_plist.display())))?;
    let product = version
        .str("ProductVersion")
        .unwrap_or("unknown")
        .to_string();
    let build = version
        .str("ProductBuildVersion")
        .unwrap_or("unknown")
        .to_string();
    let id = format!("ios-{product}-{build}").to_ascii_lowercase();
    let dir = paths.runtimes().join(&id);
    if dir.join("runtime.json").exists() {
        if o.agent.is_some() || o.device_type.is_some() {
            // Re-importing with --agent/--device-type adds them to the runtime.
            let record = store::read_json(&dir.join("runtime.json")).map_err(ApiError::internal)?;
            let record = attach_agent_and_device(&dir, record, o)?;
            store::write_json(&dir.join("runtime.json"), &record).map_err(ApiError::internal)?;
            let ready = check(&record).is_ok();
            return Ok(record.set("updated", true).set("ready", ready));
        }
        return Err(ApiError::new(
            409,
            "conflict",
            format!("runtime {id} is already imported (sable runtime rm {id} first)"),
        )
        .hint("to add the agent or a device type to it, re-run the import with --agent DYLIB or --device-type DIR"));
    }
    let libs_src = match &o.host_libs {
        Some(d) => Some(d.clone()),
        None if cfg!(target_os = "macos") => Some(PathBuf::from("/usr/lib/system")),
        None => None,
    };
    std::fs::create_dir_all(dir.join("hostlib")).map_err(ApiError::internal)?;
    let mut missing = Vec::new();
    for lib in HOST_LIBS {
        match libs_src
            .as_ref()
            .map(|d| d.join(lib))
            .filter(|p| p.is_file())
        {
            Some(p) => {
                std::fs::copy(&p, dir.join("hostlib").join(lib)).map_err(ApiError::internal)?;
            }
            None => missing.push(lib),
        }
    }
    let dyld_cache = find_dyld_cache(&root, o.dyld_cache.as_deref(), &build).map_err(|e| {
        let _ = std::fs::remove_dir_all(&dir);
        ApiError::invalid(e)
    })?;
    let needs_cache = !root.join(SHIPPED_CACHE).is_file();
    let stored_cache = match &dyld_cache {
        Some(src) if !o.reference => {
            // the cache files only (a few GB); dyld_sim maps them by name
            let dst = dir.join("dyldcache");
            std::fs::create_dir_all(&dst).map_err(ApiError::internal)?;
            for e in std::fs::read_dir(src)
                .map_err(ApiError::internal)?
                .flatten()
            {
                let name = e.file_name();
                if name
                    .to_string_lossy()
                    .starts_with("dyld_sim_shared_cache_arm64")
                {
                    std::fs::copy(e.path(), dst.join(&name)).map_err(ApiError::internal)?;
                }
            }
            Some(dst)
        }
        other => other.clone(),
    };
    let mut unreadable: Vec<PathBuf> = Vec::new();
    let (stored_root, bytes) = if o.reference {
        (root.clone(), 0)
    } else if let Some((_scratch, written)) = &extracted {
        let dst = dir.join("root");
        std::fs::rename(&root, &dst).map_err(|e| {
            let _ = std::fs::remove_dir_all(&dir);
            ApiError::internal(format!("moving the extracted runtime into the store: {e}"))
        })?;
        (dst, *written)
    } else {
        let dst = dir.join("root");
        let with_apps = o.with_apps;
        let top = root.clone();
        // Built-in apps (Safari, Maps, ...) are not needed to run your own app.
        let skip = move |p: &Path| {
            !with_apps
                && p.parent() == Some(top.as_path())
                && p.file_name().is_some_and(|n| n == "Applications")
        };
        let bytes = store::copy_tree_lenient(&root, &dst, &skip, &mut unreadable).map_err(|e| {
            let _ = std::fs::remove_dir_all(&dir);
            ApiError::new(500, "copy_failed", e).hint("check free space in $SABLE_HOME (a runtime needs about 16 GB), or import with --reference to use it in place")
        })?;
        (dst, bytes)
    };
    let record = Json::obj()
        .set("id", id.as_str())
        .set("kind", "ios-simulator")
        .set("version", product.as_str())
        .set("build", build.as_str())
        .set("source", source.display().to_string())
        .set("source_form", form)
        .set("mode", if o.reference { "reference" } else { "copy" })
        .set("root", stored_root.display().to_string())
        .set("host_libs", dir.join("hostlib").display().to_string())
        .set(
            "dyld_cache",
            stored_cache
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        )
        .set("bytes_copied", bytes)
        .set("imported_at", store::now_unix())
        .set("license", "Apple software under the Xcode and Apple SDKs Agreement; local use only, never redistributed by Sable")
        .set("missing_host_libs", missing.clone())
        .set(
            "skipped_unreadable",
            unreadable
                .iter()
                .map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string())
                .collect::<Vec<_>>(),
        );
    let record = attach_agent_and_device(&dir, record, o)?;
    store::write_json(&dir.join("runtime.json"), &record).map_err(ApiError::internal)?;
    let no_cache = needs_cache && stored_cache.is_none();
    let mut out = record.set("ready", missing.is_empty() && !no_cache);
    if no_cache {
        out = out.set(
            "problem",
            format!(
                "iOS {product} ships no dyld shared cache: boot a Simulator device on it once on a Mac, then re-import with --dyld-cache {CORESIM_CACHES}/<macOS build>/<runtime id>.{build}"
            ),
        );
    }
    if !missing.is_empty() {
        out = out.set(
            "problem",
            format!(
                "host libraries {} were not found; copy them from a Mac's /usr/lib/system and re-import with --host-libs DIR",
                missing.join(", ")
            ),
        );
    }
    Ok(out)
}

/// Map a path inside an Xcode .xip to its place in a RuntimeRoot, for the first
/// `*.simruntime` the archive holds. Built-in apps are skipped unless asked.
fn runtime_member(
    p: &str,
    with_apps: bool,
    chosen: &std::cell::RefCell<Option<String>>,
) -> Option<PathBuf> {
    let (_, after) = p.split_once("/Library/Developer/CoreSimulator/Profiles/Runtimes/")?;
    let (bundle, rest) = after.split_once('/')?;
    if !bundle.ends_with(".simruntime") {
        return None;
    }
    let inner = rest.strip_prefix("Contents/Resources/RuntimeRoot/")?;
    if inner.is_empty()
        || (!with_apps && (inner == "Applications" || inner.starts_with("Applications/")))
    {
        return None;
    }
    let mut c = chosen.borrow_mut();
    match c.as_deref() {
        Some(b) if b != bundle => return None,
        None => *c = Some(bundle.to_string()),
        _ => {}
    }
    Some(PathBuf::from(inner))
}

pub fn remove(paths: &Paths, id: &str) -> Result<Json, ApiError> {
    if id == PROFILE_RUNTIME {
        return Err(ApiError::invalid(
            "the built-in profile runtime cannot be removed",
        ));
    }
    let dir = paths.runtimes().join(id);
    if !dir.join("runtime.json").is_file() {
        return Err(ApiError::not_found(format!("no runtime {id}")));
    }
    std::fs::remove_dir_all(&dir).map_err(ApiError::internal)?;
    Ok(Json::obj().set("removed", id))
}

/// Sable's agent source, for building it on a Mac with Xcode.
fn agent_source() -> Option<PathBuf> {
    let mut c = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../sable/agent/SableAgent.m")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        c.push(dir.join("../share/sable/agent/SableAgent.m"));
    }
    c.into_iter().find(|p| p.is_file())
}

/// Build the agent with the iphonesimulator SDK (macOS with Xcode only).
fn build_agent(out: &Path) -> Result<(), String> {
    let src = agent_source().ok_or("Sable's agent source (SableAgent.m) was not found")?;
    let status = std::process::Command::new("xcrun")
        .args([
            "--sdk",
            "iphonesimulator",
            "clang",
            "-arch",
            "arm64",
            "-mios-simulator-version-min=17.0",
            "-fobjc-arc",
            "-O1",
            "-dynamiclib",
        ])
        .args([
            "-framework",
            "Foundation",
            "-framework",
            "CoreGraphics",
            "-framework",
            "QuartzCore",
            "-framework",
            "UIKit",
        ])
        .args(["-install_name", "/sable/agent/libSableAgent.dylib"])
        .arg(&src)
        .arg("-o")
        .arg(out)
        .status()
        .map_err(|e| format!("running xcrun: {e}"))?;
    if !status.success() {
        return Err(format!("building the agent failed ({status})"));
    }
    let _ = std::process::Command::new("codesign")
        .args(["-s", "-", "-f"])
        .arg(out)
        .output();
    Ok(())
}

/// The newest iPhone Pro device type CoreSimulator has on this Mac.
fn default_device_type() -> Option<PathBuf> {
    let dir = Path::new("/Library/Developer/CoreSimulator/Profiles/DeviceTypes");
    let preferred = dir.join("iPhone 18 Pro.simdevicetype");
    if preferred.is_dir() {
        return Some(preferred);
    }
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("iPhone") && n.ends_with(" Pro.simdevicetype"))
        })
        .collect();
    v.sort();
    v.pop()
}

/// The main screen (pixels, scale) a device type's capabilities describe.
fn device_screen(caps: &Json) -> Option<(u32, u32, u32)> {
    match caps {
        Json::Obj(m) => {
            if let (Some(w), Some(h), Some(s)) =
                (caps.num("width"), caps.num("height"), caps.num("scale"))
                && caps.num("screenID").unwrap_or(1.0) == 1.0
            {
                return Some((w as u32, h as u32, s as u32));
            }
            m.values().find_map(device_screen)
        }
        Json::Arr(a) => a.iter().find_map(device_screen),
        _ => None,
    }
}

/// Copy the agent and device type into the runtime's directory and record them.
fn attach_agent_and_device(
    dir: &Path,
    mut record: Json,
    o: &ImportOptions,
) -> Result<Json, ApiError> {
    let agent_dir = dir.join("agent");
    std::fs::create_dir_all(&agent_dir).map_err(ApiError::internal)?;
    let agent_dst = agent_dir.join("libSableAgent.dylib");
    let mut agent_note = None;
    match &o.agent {
        Some(src) => {
            std::fs::copy(src, &agent_dst)
                .map_err(|e| ApiError::invalid(format!("{}: {e}", src.display())))?;
        }
        None if record.str("agent").is_none() && cfg!(target_os = "macos") => {
            if let Err(e) = build_agent(&agent_dst) {
                agent_note = Some(e);
            }
        }
        None => {}
    }
    if agent_dst.is_file() {
        record = record.set("agent", agent_dst.display().to_string());
    } else if record.str("agent").is_none() {
        record = record.set(
            "agent_problem",
            agent_note.unwrap_or_else(|| {
                "no agent: apps run headless (no frames or input). Build it on a Mac (scripts/build-sim-agent.sh) and re-import with --agent DYLIB".into()
            }),
        );
    }
    let src = o.device_type.clone().or_else(|| {
        if cfg!(target_os = "macos") && record.str("device_type").is_none() {
            default_device_type()
        } else {
            None
        }
    });
    if let Some(src) = src {
        let caps = src.join("Contents/Resources/capabilities.plist");
        if !caps.is_file() {
            return Err(ApiError::invalid(format!(
                "{} is not a device type (no Contents/Resources/capabilities.plist)",
                src.display()
            )));
        }
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "device.simdevicetype".into());
        let dst = dir.join("devicetypes").join(&name);
        let res = dst.join("Contents/Resources");
        std::fs::create_dir_all(&res).map_err(ApiError::internal)?;
        for f in ["capabilities.plist", "profile.plist"] {
            let p = src.join("Contents/Resources").join(f);
            if p.is_file() {
                std::fs::copy(&p, res.join(f)).map_err(ApiError::internal)?;
            }
        }
        record = record.set("device_type", dst.display().to_string());
        if let Some((w, h, s)) = std::fs::read(&caps)
            .ok()
            .and_then(|b| crate::plist::parse(&b).ok())
            .and_then(|c| device_screen(&c))
        {
            record = record.set(
                "screen",
                Json::obj()
                    .set("width_px", w)
                    .set("height_px", h)
                    .set("scale", s),
            );
        }
    }
    Ok(record)
}
