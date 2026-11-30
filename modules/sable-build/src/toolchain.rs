//! The open tools `sable build` runs as processes, and how it finds them:
//!
//! - `swiftc`, `clang`: the open-source Swift toolchain for Linux (swift.org,
//!   6.4.x for the iOS 27 SDK). `$SABLE_SWIFT` (a toolchain `bin` directory or
//!   the `swiftc` path) or `swiftc` on PATH.
//! - `ld64.lld`: upstream LLVM lld. The Swift toolchain's own lld carries a
//!   downstream patch that refuses to link for any Apple platform
//!   (swiftlang/llvm-project, lld/MachO/InputFiles.cpp `checkCompatibility`),
//!   so it is rejected. `$SABLE_LD64` or the tools directory's `libexec/ld64.lld`
//!   or an upstream `ld64.lld` on PATH / under /usr/lib/llvm-*/bin.
//! - The macro plugin server (OpenAppleMacros, MIT) for the macro modules that
//!   Apple ships only in Xcode (SwiftUIMacros, PreviewsMacros, ...).
//! - `sable-actool` (AssetKit, MIT) for asset catalogs.
//!
//! The tools directory is `$SABLE_BUILD_TOOLS`, else the directory above the
//! running `sable` binary (the sable-build image installs to /opt/sable).
use crate::fsutil::{self, Tool};
use sabled::error::ApiError;
use sabled::json::Json;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Toolchain {
    pub swiftc: PathBuf,
    pub swift: PathBuf,
    pub clang: PathBuf,
    pub ld64: PathBuf,
    pub swift_version: String,
    /// `-external-plugin-path DIR#SERVER` for Xcode-only macro modules.
    pub plugin_dir: Option<PathBuf>,
    pub plugin_server: Option<PathBuf>,
    pub macro_modules: Vec<String>,
    pub actool: Option<PathBuf>,
}

pub fn tools_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SABLE_BUILD_TOOLS") {
        return Some(PathBuf::from(d));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?.to_path_buf();
    dir.join("libexec").is_dir().then_some(dir)
}

fn not_swiftlang_lld(path: &Path) -> bool {
    match std::process::Command::new(path).arg("--version").output() {
        Ok(o) => {
            let v = String::from_utf8_lossy(&o.stdout).to_string()
                + &String::from_utf8_lossy(&o.stderr);
            o.status.success() && v.contains("LLD") && !v.contains("swiftlang")
        }
        Err(_) => false,
    }
}

fn find_ld64(tools: Option<&Path>) -> Result<PathBuf, ApiError> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("SABLE_LD64") {
        candidates.push(p.into());
    }
    if let Some(t) = tools {
        candidates.push(t.join("libexec/ld64.lld"));
    }
    for name in [
        "ld64.lld",
        "ld64.lld-21",
        "ld64.lld-20",
        "ld64.lld-19",
        "ld64.lld-18",
    ] {
        if let Some(p) = fsutil::which(name) {
            candidates.push(p);
        }
    }
    if let Ok(entries) = std::fs::read_dir("/usr/lib") {
        let mut llvm: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| fsutil::file_name(p).starts_with("llvm-"))
            .map(|p| p.join("bin/ld64.lld"))
            .collect();
        llvm.sort();
        candidates.extend(llvm.into_iter().rev());
    }
    for c in &candidates {
        if c.exists() && not_swiftlang_lld(c) {
            return Ok(c.clone());
        }
    }
    Err(ApiError::new(
        412,
        "no_linker",
        format!(
            "no usable ld64.lld. The Swift toolchain's lld refuses Apple platforms; install upstream LLVM lld \
             (Debian/Ubuntu: apt.llvm.org lld-21) or set SABLE_LD64. Tried: {}",
            if candidates.is_empty() {
                "nothing on PATH".to_string()
            } else {
                candidates
                    .iter()
                    .map(|c| c.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
    ))
}

impl Toolchain {
    pub fn find() -> Result<Toolchain, ApiError> {
        let swiftc = match std::env::var_os("SABLE_SWIFT").map(PathBuf::from) {
            Some(p) if p.is_dir() => p.join("swiftc"),
            Some(p) => p,
            None => fsutil::which("swiftc").ok_or_else(|| {
                ApiError::new(
                    412,
                    "no_swift",
                    "no Swift toolchain: install the open-source Swift 6.4 toolchain for Linux (swift.org) \
                     or use the sable-build image, or set SABLE_SWIFT to its bin directory",
                )
            })?,
        };
        let bin = swiftc.parent().map(Path::to_path_buf).unwrap_or_default();
        let swift_version = Tool::new(&swiftc, "swiftc --version")
            .arg("--version")
            .run(false)?
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        let clang = [bin.join("clang"), PathBuf::from("clang")]
            .into_iter()
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("clang"));
        let tools = tools_dir();
        let ld64 = find_ld64(tools.as_deref())?;
        let (mut plugin_dir, mut plugin_server, mut macro_modules) = (None, None, Vec::new());
        if let Some(t) = &tools {
            let server = t.join("libexec/OpenAppleMacrosServer");
            let dir = t.join("lib/plugins");
            if server.is_file() && dir.is_dir() {
                macro_modules = std::fs::read_dir(&dir)
                    .map(|r| {
                        r.flatten()
                            .filter_map(|e| {
                                let n = fsutil::file_name(&e.path());
                                n.strip_prefix("lib")?
                                    .strip_suffix(".so")
                                    .map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                macro_modules.sort();
                plugin_dir = Some(dir);
                plugin_server = Some(server);
            }
        }
        let actool = tools
            .as_ref()
            .map(|t| t.join("libexec/sable-actool"))
            .filter(|p| p.is_file())
            .or_else(|| fsutil::which("sable-actool"));
        Ok(Toolchain {
            swift: bin.join("swift"),
            swiftc,
            clang,
            ld64,
            swift_version,
            plugin_dir,
            plugin_server,
            macro_modules,
            actool,
        })
    }

    /// swiftc flags that make Xcode-only macro modules resolve.
    pub fn plugin_flags(&self) -> Vec<String> {
        match (&self.plugin_dir, &self.plugin_server) {
            (Some(d), Some(s)) => vec![
                "-external-plugin-path".into(),
                format!("{}#{}", d.display(), s.display()),
            ],
            _ => Vec::new(),
        }
    }

    /// "6.4" from "Swift version 6.4.3 (swift-6.4.3-RELEASE)".
    pub fn swift_minor(&self) -> String {
        minor_of(&self.swift_version)
    }

    pub fn json(&self) -> Json {
        Json::obj()
            .set("swiftc", self.swiftc.display().to_string())
            .set("swift_version", self.swift_version.as_str())
            .set("ld64", self.ld64.display().to_string())
            .set(
                "macro_plugin_server",
                self.plugin_server.as_ref().map(|p| p.display().to_string()),
            )
            .set(
                "macro_modules",
                Json::Arr(
                    self.macro_modules
                        .iter()
                        .map(|m| Json::from(m.as_str()))
                        .collect(),
                ),
            )
            .set(
                "actool",
                self.actool.as_ref().map(|p| p.display().to_string()),
            )
    }
}

/// The first `X.Y` in a compiler version string.
/// The toolchain's open-source Foundation macros (`#Predicate`, `#Expression`)
/// expand to `FoundationEssentials.…`, Linux swift-foundation's module; the
/// iOS SDK has those types in `Foundation` and no FoundationEssentials module.
pub fn foundation_alias() -> Vec<String> {
    vec!["-module-alias".into(), "FoundationEssentials=Foundation".into()]
}

pub fn minor_of(text: &str) -> String {
    for word in text.split([' ', '(', '-']) {
        let parts: Vec<&str> = word.split('.').collect();
        if parts.len() >= 2
            && parts
                .iter()
                .take(2)
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            return format!("{}.{}", parts[0], parts[1]);
        }
    }
    String::new()
}

/// macOS cross-check: install and launch on Apple's Simulator with simctl.
pub fn run_on_simulator(app: &Path, bundle_id: &str, udid: Option<&str>) -> Result<Json, ApiError> {
    if !cfg!(target_os = "macos") {
        return Err(ApiError::not_supported(
            "--simulator runs the app on Apple's Simulator and needs macOS with Xcode; on Linux use --run (Sable)",
        ));
    }
    let udid = udid.unwrap_or("booted").to_string();
    Tool::new("xcrun", "simctl install")
        .args(["simctl", "install", &udid])
        .arg(app)
        .run(false)?;
    let out = Tool::new("xcrun", "simctl launch")
        .args([
            "simctl",
            "launch",
            "--terminate-running-process",
            &udid,
            bundle_id,
        ])
        .run(false)?;
    let pid = out
        .rsplit(':')
        .next()
        .and_then(|p| p.trim().parse::<f64>().ok())
        .unwrap_or(0.0);
    Ok(Json::obj()
        .set("udid", udid)
        .set("bundle_id", bundle_id)
        .set("pid", pid))
}

#[cfg(test)]
mod tests {
    #[test]
    fn minor() {
        assert_eq!(
            super::minor_of("Swift version 6.4.3 (swift-6.4.3-RELEASE)"),
            "6.4"
        );
        assert_eq!(
            super::minor_of(
                "Apple Swift version 6.4.2 effective-5.10 (swiftlang-6.4.2.1.9 clang-2100.4.1.1)"
            ),
            "6.4"
        );
    }
}
