//! The one local store for Apple assets the user imports from their own Xcode
//! install, shared by every importer (`sable runtime import`, `sable sdk import`):
//!
//!   $SABLE_HOME/apple/
//!     LICENSE-ACCEPTED        written once the user accepts the notice below
//!     runtimes/<id>/          iOS Simulator runtimes: runtime.json, root/, hostlib/, cache/
//!     sdks/<id>/              iPhoneSimulator SDKs and toolchain pieces: sdk.json, ...
//!     tmp/                    scratch for .xip expansion, removed after each import
//!
//! Sable never ships, bakes into an image, or uploads anything under this
//! directory. Each asset kind keeps a `<kind>.json` record with at least `id`,
//! `kind`, `version`, `build`, `source`, `mode` ("copy" | "reference") and
//! `imported_at`, so `sable runtime ls`, `sable sdk ls` and `/v1/info` can list
//! them the same way.
use crate::error::ApiError;
use crate::json::Json;
use crate::store::{self, Paths};
use std::path::{Path, PathBuf};

pub const LICENSE_NOTICE: &str = "\
Apple's iOS Simulator runtime, iPhoneSimulator SDK, toolchain and any macOS host
libraries are Apple software licensed to you under the Xcode and Apple SDKs
Agreement. Sable does not include or redistribute any of it. Importing copies
files you already have into a local store on this machine ($SABLE_HOME/apple) so
that Sable can use them. You are responsible for using them only as your licence
with Apple permits. Never bake imported Apple files into an image you distribute.
Pass --accept-apple-license once (or set SABLE_ACCEPT_APPLE_LICENSE=1) to confirm
you have read this; the acceptance is recorded in $SABLE_HOME/apple.";

pub fn root(paths: &Paths) -> PathBuf {
    paths.home.join("apple")
}
pub fn runtimes_dir(paths: &Paths) -> PathBuf {
    root(paths).join("runtimes")
}
pub fn sdks_dir(paths: &Paths) -> PathBuf {
    root(paths).join("sdks")
}
fn marker(paths: &Paths) -> PathBuf {
    root(paths).join("LICENSE-ACCEPTED")
}

pub fn license_accepted(paths: &Paths) -> bool {
    std::env::var("SABLE_ACCEPT_APPLE_LICENSE").as_deref() == Ok("1") || marker(paths).is_file()
}

/// Gate for every import. `accept` is the caller's --accept-apple-license; it
/// records the acceptance so later imports (of any kind) need not repeat it.
pub fn require_license(paths: &Paths, accept: bool) -> Result<(), ApiError> {
    if accept && !marker(paths).is_file() {
        std::fs::create_dir_all(root(paths)).map_err(ApiError::internal)?;
        let text = format!("accepted_at={}\n\n{LICENSE_NOTICE}\n", store::now_unix());
        std::fs::write(marker(paths), text).map_err(ApiError::internal)?;
    }
    if license_accepted(paths) {
        Ok(())
    } else {
        Err(ApiError::new(
            412,
            "license_not_accepted",
            LICENSE_NOTICE.replace('\n', " "),
        ))
    }
}

/// A scratch directory under apple/tmp, removed when dropped.
pub struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new(paths: &Paths) -> Result<Scratch, ApiError> {
        let dir = root(paths).join("tmp").join(store::random_hex(4));
        std::fs::create_dir_all(&dir).map_err(ApiError::internal)?;
        Ok(Scratch(dir))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Expand selected parts of an Xcode `.xip` into a fresh scratch directory
/// (see [`crate::xip`]): `select` maps an archive path such as
/// `Xcode.app/Contents/Developer/...` to an output path, or None to skip it.
/// Progress goes to stderr. Needs only the `xz` tool.
pub fn extract_xip(
    paths: &Paths,
    xip: &Path,
    select: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<(Scratch, crate::xip::Stats), ApiError> {
    let scratch = Scratch::new(paths)?;
    let last = std::cell::Cell::new(0u64);
    let started = std::time::Instant::now();
    let progress = |done: u64, total: u64| {
        let pct = done * 100 / total.max(1);
        if pct >= last.get() + 5 || done == total {
            last.set(pct);
            eprintln!(
                "  {pct:>3}% of {} ({:.0} s)",
                xip.display(),
                started.elapsed().as_secs_f64()
            );
        }
    };
    let stats = crate::xip::expand(xip, &scratch.0, select, &progress).map_err(|e| {
        if e.contains("needs the xz tool") {
            ApiError::new(412, "missing_tool", e)
        } else {
            ApiError::invalid(format!("{}: {e}", xip.display()))
        }
    })?;
    Ok((scratch, stats))
}

/// Expand a whole `.xip` into `work` (every file: tens of GB for Xcode);
/// prefer [`extract_xip`] with a selector. Returns the Xcode .app inside.
pub fn expand_xip(xip: &Path, work: &Path) -> Result<PathBuf, ApiError> {
    let all = |p: &str| Some(PathBuf::from(p));
    crate::xip::expand(xip, work, &all, &|_, _| {})
        .map_err(|e| ApiError::invalid(format!("{}: {e}", xip.display())))?;
    std::fs::read_dir(work)
        .map_err(ApiError::internal)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| ApiError::invalid("the .xip did not contain an Xcode .app"))
}

/// The Xcode.app a user pointed at: an Xcode .app directory, or a .xip
/// (fully expanded into `work`; importers should use [`extract_xip`] with a
/// selector instead). None when `path` is neither.
pub fn xcode_app(path: &Path, work: &Path) -> Result<Option<PathBuf>, ApiError> {
    if path.extension().is_some_and(|e| e == "xip") {
        return expand_xip(path, work).map(Some);
    }
    if path.join("Contents/Developer").is_dir() {
        return Ok(Some(path.to_path_buf()));
    }
    Ok(None)
}

/// Every `<kind>.json` record under `dir` (one subdirectory per asset).
pub fn records(dir: &Path, kind_file: &str) -> Vec<Json> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        dirs.sort();
        for d in dirs {
            if let Ok(r) = store::read_json(&d.join(kind_file)) {
                out.push(r);
            }
        }
    }
    out
}
