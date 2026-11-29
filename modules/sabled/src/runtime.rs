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
use std::process::Command;

pub const LICENSE_NOTICE: &str = "\
Apple's iOS Simulator runtime, its dyld shared cache and the macOS host libraries
are Apple software licensed to you under the Xcode and Apple SDKs Agreement.
Sable does not include or redistribute any of it. `sable runtime import` copies
files you already have into a local store on this machine ($SABLE_HOME/runtimes)
so that Sable can load them. You are responsible for using them only as your
licence with Apple permits. Never bake an imported runtime into an image you
distribute. Pass --accept-apple-license (or SABLE_ACCEPT_APPLE_LICENSE=1) to
confirm you have read this.";

pub const HOST_LIBS: [&str; 3] = [
    "libsystem_kernel.dylib",
    "libsystem_platform.dylib",
    "libsystem_pthread.dylib",
];

pub struct ImportOptions {
    pub path: PathBuf,
    pub reference: bool,
    pub host_libs: Option<PathBuf>,
    pub accept_license: bool,
    pub with_apps: bool,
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

fn which(tool: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
        .unwrap_or(false)
}

/// Expand an Xcode .xip into `work`; returns the Xcode.app inside.
fn expand_xip(xip: &Path, work: &Path) -> Result<PathBuf, ApiError> {
    std::fs::create_dir_all(work).map_err(ApiError::internal)?;
    let status = if cfg!(target_os = "macos") {
        Command::new("xip")
            .arg("--expand")
            .arg(xip)
            .current_dir(work)
            .status()
    } else if which("xar") && which("pbzx") && which("cpio") {
        Command::new("sh")
            .arg("-c")
            .arg("xar -xf \"$1\" -C \"$2\" && cd \"$2\" && pbzx -n Content | cpio -i --quiet && rm -f Content Metadata")
            .arg("sh")
            .arg(xip)
            .arg(work)
            .status()
    } else {
        return Err(ApiError::not_supported(
            "expanding a .xip on Linux needs the xar, pbzx and cpio tools on PATH; or expand it on a Mac and import the Xcode.app or .simruntime",
        ));
    };
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            return Err(ApiError::invalid(format!(
                "expanding {} failed: {s}",
                xip.display()
            )));
        }
        Err(e) => {
            return Err(ApiError::internal(format!(
                "running the .xip expander: {e}"
            )));
        }
    }
    std::fs::read_dir(work)
        .map_err(ApiError::internal)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| ApiError::invalid("the .xip did not contain an Xcode .app"))
}

/// Resolve what the user pointed at to a RuntimeRoot directory.
fn resolve_root(path: &Path, work: &Path) -> Result<(PathBuf, String), ApiError> {
    let mut path = path.to_path_buf();
    if path.extension().is_some_and(|e| e == "xip") {
        path = expand_xip(&path, work)?;
    }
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
    if !o.accept_license && std::env::var("SABLE_ACCEPT_APPLE_LICENSE").as_deref() != Ok("1") {
        return Err(ApiError::new(
            412,
            "license_not_accepted",
            LICENSE_NOTICE.replace('\n', " "),
        ));
    }
    paths.ensure().map_err(ApiError::internal)?;
    let work = paths.home.join("tmp").join(store::random_hex(4));
    let result = import_inner(paths, o, &work);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn import_inner(paths: &Paths, o: &ImportOptions, work: &Path) -> Result<Json, ApiError> {
    let source = o
        .path
        .canonicalize()
        .map_err(|e| ApiError::invalid(format!("{}: {e}", o.path.display())))?;
    let (root, form) = resolve_root(&source, work)?;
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
        return Err(ApiError::new(
            409,
            "conflict",
            format!("runtime {id} is already imported (sable runtime rm {id} first)"),
        ));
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
    let (stored_root, bytes) = if o.reference {
        (root.clone(), 0)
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
        let bytes = store::copy_tree(&root, &dst, &skip).map_err(|e| {
            let _ = std::fs::remove_dir_all(&dir);
            ApiError::internal(e)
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
        .set("bytes_copied", bytes)
        .set("imported_at", store::now_unix())
        .set("license", "Apple software under the Xcode and Apple SDKs Agreement; local use only, never redistributed by Sable")
        .set("missing_host_libs", missing.clone());
    store::write_json(&dir.join("runtime.json"), &record).map_err(ApiError::internal)?;
    let mut out = record.set("ready", missing.is_empty());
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
