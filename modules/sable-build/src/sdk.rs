//! `sable sdk import|ls|rm`: the iPhoneSimulator SDK and the few toolchain
//! pieces an open-source Swift toolchain needs to target it, taken from the
//! user's own Xcode into the shared Apple asset store (`sabled::apple`):
//!
//!   $SABLE_HOME/apple/sdks/<id>/
//!     sdk.json                     the record (id, versions, source, mode)
//!     NOTICE.txt                   where the files came from, and the licence
//!     iPhoneSimulator.sdk/         Platforms/iPhoneSimulator.platform/Developer/SDKs/...
//!     usr/lib/swift/               Xcode toolchain resource dir: shims, apinotes,
//!                                  iphonesimulator/ (compatibility libs, no prebuilt-modules),
//!                                  clang -> ../clang/<v>
//!     usr/lib/clang/<v>/           clang builtin headers and lib/darwin/*iossim* runtimes
//!
//! Nothing else from Xcode is copied: compilers, the linker, actool, ibtool and
//! the macro plugins are not, because `sable build` uses open replacements.
use crate::fsutil::{self, copy_tree};
use crate::{Args, Fail};
use sabled::apple;
use sabled::error::ApiError;
use sabled::json::Json;
use sabled::store::{self, Paths};
use std::path::{Path, PathBuf};

pub const KIND_FILE: &str = "sdk.json";

pub const USAGE: &str = "usage: sable sdk import XCODE [--accept-apple-license] [--reference] [--id ID] [--no-prebuild] | sable sdk prebuild [ID] | sable sdk ls | sable sdk rm ID";

/// Compile the SDK's Swift modules for the installed compiler (see prebuild.rs).
/// Skipped, with a note, where no Linux build toolchain is installed.
fn prebuild(paths: &Paths, id: Option<&str>, json: bool) -> Result<Option<Json>, ApiError> {
    let sdk = resolve(paths, id)?;
    let tc = match crate::toolchain::Toolchain::find() {
        Ok(t) => t,
        Err(e) => {
            if !json {
                eprintln!(
                    "note: the SDK's Swift modules were not precompiled ({}); the first `sable build` does it",
                    e.message
                );
            }
            return Ok(None);
        }
    };
    let cache = crate::build::module_cache(paths, &sdk, &tc);
    let log = crate::build::Log {
        verbose: false,
        quiet: json,
    };
    Ok(Some(crate::prebuild::build(&sdk, &tc, &cache, &log)?))
}

/// An imported SDK, with absolute paths resolved.
#[derive(Clone, Debug)]
pub struct Sdk {
    pub id: String,
    pub version: String,
    pub build: String,
    /// `swift-compiler-version` the SDK's .swiftinterface files were written by.
    pub swift_version: String,
    pub sdk: PathBuf,
    /// Swift resource directory (`-resource-dir`).
    pub swift_resource: PathBuf,
    /// clang resource directory (builtin headers, darwin runtimes).
    pub clang_resource: PathBuf,
    pub record: Json,
}

impl Sdk {
    pub fn from_record(dir: &Path, r: &Json) -> Result<Sdk, ApiError> {
        let at = |key: &str| -> Result<PathBuf, ApiError> {
            let p = r.str(key).ok_or_else(|| {
                ApiError::internal(format!("{}: sdk.json lacks {key}", dir.display()))
            })?;
            let p = PathBuf::from(p);
            Ok(if p.is_absolute() { p } else { dir.join(p) })
        };
        let sdk = Sdk {
            id: r.str("id").unwrap_or("").to_string(),
            version: r.str("version").unwrap_or("").to_string(),
            build: r.str("build").unwrap_or("").to_string(),
            swift_version: r.str("swift_interface_compiler").unwrap_or("").to_string(),
            sdk: at("sdk_path")?,
            swift_resource: at("swift_resource_dir")?,
            clang_resource: at("clang_resource_dir")?,
            record: r.clone(),
        };
        for p in [&sdk.sdk, &sdk.swift_resource, &sdk.clang_resource] {
            if !p.is_dir() {
                return Err(ApiError::not_found(format!(
                    "SDK {}: {} is missing (re-import it with `sable sdk import`)",
                    sdk.id,
                    p.display()
                )));
            }
        }
        Ok(sdk)
    }

    /// clang runtime archive for the simulator (`___isPlatformVersionAtLeast` etc.).
    pub fn clang_rt(&self) -> PathBuf {
        self.clang_resource.join("lib/darwin/libclang_rt.iossim.a")
    }
}

pub fn list(paths: &Paths) -> Vec<Json> {
    apple::records(&apple::sdks_dir(paths), KIND_FILE)
        .into_iter()
        .map(|r| {
            let dir = apple::sdks_dir(paths).join(r.str("id").unwrap_or(""));
            match Sdk::from_record(&dir, &r) {
                Ok(_) => r.set("ready", true),
                Err(e) => r.set("ready", false).set("problem", e.message),
            }
        })
        .collect()
}

/// The SDK a build uses: `wanted` by id (or unique prefix), else the newest ready one.
pub fn resolve(paths: &Paths, wanted: Option<&str>) -> Result<Sdk, ApiError> {
    let dir = apple::sdks_dir(paths);
    let records = apple::records(&dir, KIND_FILE);
    if records.is_empty() {
        return Err(ApiError::new(
            412,
            "no_sdk",
            "no iPhoneSimulator SDK is imported. Import one from your own Xcode first:\n  \
             sable sdk import /path/to/Xcode.app --accept-apple-license\n\
             (or an Xcode .xip; in Docker, mount it read-only, e.g. -v /Applications/Xcode.app:/xcode:ro)",
        ));
    }
    let pick: Vec<&Json> = match wanted {
        Some(w) => records
            .iter()
            .filter(|r| r.str("id").is_some_and(|id| id == w || id.starts_with(w)))
            .collect(),
        None => records.iter().collect(),
    };
    let mut ready: Vec<Sdk> = Vec::new();
    let mut problems = Vec::new();
    for r in pick {
        let d = dir.join(r.str("id").unwrap_or(""));
        match Sdk::from_record(&d, r) {
            Ok(s) => ready.push(s),
            Err(e) => problems.push(e.message),
        }
    }
    ready.sort_by_key(|a| version_key(&a.version));
    match (wanted, ready.len()) {
        (_, 0) => Err(ApiError::not_found(match wanted {
            Some(w) if problems.is_empty() => {
                format!("no imported SDK matches {w} (see `sable sdk ls`)")
            }
            _ => problems.join("; "),
        })),
        (Some(w), n) if n > 1 && !ready.iter().any(|s| s.id == w) => {
            Err(ApiError::invalid(format!(
                "--sdk {w} matches {}",
                ready
                    .iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        }
        (Some(w), _) => Ok(ready
            .iter()
            .find(|s| s.id == w)
            .cloned()
            .unwrap_or_else(|| ready.pop().unwrap())),
        (None, _) => Ok(ready.pop().unwrap()),
    }
}

fn version_key(v: &str) -> Vec<u32> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

pub struct ImportOptions {
    pub path: PathBuf,
    pub reference: bool,
    pub accept_license: bool,
    pub id: Option<String>,
}

/// What an Xcode.app holds for us, found and versioned before copying.
struct Source {
    xcode: PathBuf,
    sdk: PathBuf,
    toolchain_lib: PathBuf,
    clang_version: String,
    version: String,
    build: String,
    xcode_version: String,
    xcode_build: String,
    swift: String,
}

fn find_source(xcode: &Path) -> Result<Source, ApiError> {
    let dev = xcode.join("Contents/Developer");
    let sdks = dev.join("Platforms/iPhoneSimulator.platform/Developer/SDKs");
    let sdk = std::fs::canonicalize(sdks.join("iPhoneSimulator.sdk"))
        .ok()
        .or_else(|| {
            std::fs::read_dir(&sdks)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    fsutil::file_name(p).starts_with("iPhoneSimulator") && fsutil::ext(p) == "sdk"
                })
        })
        .ok_or_else(|| {
            ApiError::invalid(format!(
                "{} has no iPhoneSimulator SDK (expected {})",
                xcode.display(),
                sdks.display()
            ))
        })?;
    let toolchain_lib = dev.join("Toolchains/XcodeDefault.xctoolchain/usr/lib");
    if !toolchain_lib.join("swift/iphonesimulator").is_dir() {
        return Err(ApiError::invalid(format!(
            "{} has no Swift toolchain resources (expected {})",
            xcode.display(),
            toolchain_lib.join("swift").display()
        )));
    }
    let clang_version = std::fs::read_dir(toolchain_lib.join("clang"))
        .map_err(fsutil::io(&toolchain_lib))?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| fsutil::file_name(&e.path()))
        .max()
        .ok_or_else(|| ApiError::invalid("Xcode's toolchain has no usr/lib/clang/<version>"))?;
    let settings = store::read_json(&sdk.join("SDKSettings.json"))
        .map_err(|e| ApiError::invalid(format!("reading the SDK's settings: {e}")))?;
    let version = settings
        .str("Version")
        .ok_or_else(|| ApiError::invalid("SDKSettings.json has no Version"))?
        .to_string();
    let sysver = plist_file(&sdk.join("System/Library/CoreServices/SystemVersion.plist"));
    let build = sysver
        .as_ref()
        .and_then(|p| p.str("ProductBuildVersion").map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let xv = plist_file(&xcode.join("Contents/version.plist"));
    let xcode_version = xv
        .as_ref()
        .and_then(|p| p.str("CFBundleShortVersionString").map(str::to_string))
        .unwrap_or_default();
    let xcode_build = xv
        .as_ref()
        .and_then(|p| p.str("ProductBuildVersion").map(str::to_string))
        .unwrap_or_default();
    let swift = interface_compiler(&sdk).unwrap_or_default();
    Ok(Source {
        xcode: xcode.to_path_buf(),
        sdk,
        toolchain_lib,
        clang_version,
        version,
        build,
        xcode_version,
        xcode_build,
        swift,
    })
}

fn plist_file(path: &Path) -> Option<Json> {
    sabled::plist::parse(&std::fs::read(path).ok()?).ok()
}

/// The `swift-compiler-version` line of the SDK's Swift stdlib interface.
pub fn interface_compiler(sdk: &Path) -> Option<String> {
    let dir = sdk.join("usr/lib/swift/Swift.swiftmodule");
    let file = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| fsutil::ext(p) == "swiftinterface")?;
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .take(5)
        .find_map(|l| l.strip_prefix("// swift-compiler-version: "))
        .map(str::to_string)
}

pub fn import(paths: &Paths, o: &ImportOptions) -> Result<Json, ApiError> {
    apple::require_license(paths, o.accept_license)?;
    let src_path = fsutil::absolute(&o.path);
    if !src_path.exists() {
        return Err(ApiError::not_found(format!(
            "{} does not exist",
            src_path.display()
        )));
    }
    let scratch = apple::Scratch::new(paths)?;
    if o.reference && fsutil::ext(&src_path) == "xip" {
        return Err(ApiError::invalid(
            "--reference needs an expanded Xcode.app (a .xip is expanded into a temporary directory)",
        ));
    }
    let xcode = apple::xcode_app(&src_path, &scratch.0)?.ok_or_else(|| {
        ApiError::invalid(format!(
            "{} is neither an Xcode .app nor an Xcode .xip",
            src_path.display()
        ))
    })?;
    let s = find_source(&xcode)?;
    let id =
        o.id.clone()
            .unwrap_or_else(|| format!("iphonesimulator-{}-{}", s.version, s.build).to_lowercase());
    if id.is_empty() || id.contains('/') || id.starts_with('.') {
        return Err(ApiError::invalid(format!("bad SDK id {id:?}")));
    }
    let root = apple::sdks_dir(paths);
    let dest = root.join(&id);
    let partial = root.join(format!(".{id}.partial"));
    fsutil::remove(&partial)?;
    fsutil::mkdirs(&partial)?;
    let clang_rel = format!("usr/lib/clang/{}", s.clang_version);
    let mut record = Json::obj()
        .set("id", id.as_str())
        .set("kind", "sdk")
        .set("platform", "iphonesimulator")
        .set("version", s.version.as_str())
        .set("build", s.build.as_str())
        .set("xcode_version", s.xcode_version.as_str())
        .set("xcode_build", s.xcode_build.as_str())
        .set("swift_interface_compiler", s.swift.as_str())
        .set("source", src_path.display().to_string())
        .set("imported_at", store::now_unix() as f64);
    let mut bytes = 0u64;
    if o.reference {
        record = record
            .set("mode", "reference")
            .set("sdk_path", s.sdk.display().to_string())
            .set(
                "swift_resource_dir",
                s.toolchain_lib.join("swift").display().to_string(),
            )
            .set(
                "clang_resource_dir",
                s.toolchain_lib
                    .join("clang")
                    .join(&s.clang_version)
                    .display()
                    .to_string(),
            );
    } else {
        bytes += copy_tree(&s.sdk, &partial.join("iPhoneSimulator.sdk"), &|_| false)?;
        let swift = s.toolchain_lib.join("swift");
        for part in ["shims", "apinotes"] {
            if swift.join(part).exists() {
                bytes += copy_tree(
                    &swift.join(part),
                    &partial.join("usr/lib/swift").join(part),
                    &|_| false,
                )?;
            }
        }
        bytes += copy_tree(
            &swift.join("iphonesimulator"),
            &partial.join("usr/lib/swift/iphonesimulator"),
            &|rel| {
                rel.starts_with("prebuilt-modules")
                    || fsutil::ext(rel) == "dylib" && fsutil::file_name(rel).contains("Playground")
            },
        )?;
        std::os::unix::fs::symlink(
            format!("../clang/{}", s.clang_version),
            partial.join("usr/lib/swift/clang"),
        )
        .map_err(fsutil::io(&partial))?;
        let clang = s.toolchain_lib.join("clang").join(&s.clang_version);
        bytes += copy_tree(
            &clang.join("include"),
            &partial.join(&clang_rel).join("include"),
            &|_| false,
        )?;
        let darwin = clang.join("lib/darwin");
        for e in std::fs::read_dir(&darwin)
            .map_err(fsutil::io(&darwin))?
            .flatten()
        {
            let name = fsutil::file_name(&e.path());
            if name.contains("iossim") && !name.contains("_dynamic") {
                bytes += copy_tree(
                    &e.path(),
                    &partial.join(&clang_rel).join("lib/darwin").join(&name),
                    &|_| false,
                )?;
            }
        }
        record = record
            .set("mode", "copy")
            .set("sdk_path", "iPhoneSimulator.sdk")
            .set("swift_resource_dir", "usr/lib/swift")
            .set("clang_resource_dir", clang_rel.as_str())
            .set("bytes", bytes as f64);
    }
    let notice = format!(
        "Imported by `sable sdk import` from {} (Xcode {} {}).\n\
         iPhoneSimulator SDK {} ({}); Swift interfaces by {}.\n\n{}\n",
        s.xcode.display(),
        s.xcode_version,
        s.xcode_build,
        s.version,
        s.build,
        s.swift,
        apple::LICENSE_NOTICE
    );
    fsutil::write(&partial.join("NOTICE.txt"), notice)?;
    fsutil::write(&partial.join(KIND_FILE), record.pretty() + "\n")?;
    fsutil::remove(&dest)?;
    std::fs::rename(&partial, &dest).map_err(fsutil::io(&dest))?;
    drop(scratch);
    let sdk = Sdk::from_record(&dest, &record)?;
    Ok(record
        .set("path", dest.display().to_string())
        .set("ready", !sdk.id.is_empty()))
}

pub fn remove(paths: &Paths, id: &str) -> Result<Json, ApiError> {
    let dir = apple::sdks_dir(paths).join(id);
    if id.is_empty() || id.contains('/') || !dir.join(KIND_FILE).is_file() {
        return Err(ApiError::not_found(format!(
            "no imported SDK {id} (see `sable sdk ls`)"
        )));
    }
    fsutil::remove(&dir)?;
    Ok(Json::obj().set("removed", id))
}

pub fn cli(raw: &[String]) -> Result<i32, Fail> {
    let sub = raw.first().map(String::as_str).unwrap_or("ls");
    let a = Args::parse(
        raw.get(1..).unwrap_or(&[]),
        &["--id"],
        &[
            "--accept-apple-license",
            "--reference",
            "--json",
            "--no-prebuild",
        ],
        &[],
    )?;
    let json = a.flag(&["--json"]);
    let paths = Paths::from_env();
    let out = match sub {
        "import" => {
            let path = a
                .positional
                .first()
                .ok_or_else(|| Fail::Usage(USAGE.into()))?;
            let accept = a.flag(&["--accept-apple-license"]);
            if !accept && !apple::license_accepted(&paths) {
                eprintln!("{}\n", apple::LICENSE_NOTICE);
            }
            if !json {
                eprintln!("importing the iPhoneSimulator SDK from {path} ...");
            }
            let r = import(
                &paths,
                &ImportOptions {
                    path: PathBuf::from(path),
                    reference: a.flag(&["--reference"]),
                    accept_license: accept,
                    id: a.value(&["--id"]).map(str::to_string),
                },
            )?;
            let pre = if a.flag(&["--no-prebuild"]) {
                None
            } else {
                prebuild(&paths, r.str("id"), json)?
            };
            let r = match pre {
                Some(p) => r.set("prebuilt_modules", p),
                None => r,
            };
            if !json {
                println!(
                    "imported {} (iPhoneSimulator {} {}, from Xcode {}; {} MB) into {}",
                    r.str("id").unwrap_or(""),
                    r.str("version").unwrap_or(""),
                    r.str("build").unwrap_or(""),
                    r.str("xcode_version").unwrap_or(""),
                    (r.num("bytes").unwrap_or(0.0) / 1e6).round(),
                    r.str("path").unwrap_or("")
                );
                return Ok(0);
            }
            r
        }
        "prebuild" => {
            let r = prebuild(&paths, a.positional.first().map(String::as_str), json)?
                .ok_or_else(|| ApiError::new(412, "no_toolchain", "no Linux Swift toolchain found to compile with (run in the sable-build image)"))?;
            if !json {
                println!(
                    "compiled {} of {} Swift modules in {}s ({} jobs)",
                    r.num("built").unwrap_or(0.0),
                    r.num("modules").unwrap_or(0.0),
                    r.num("seconds").unwrap_or(0.0),
                    r.num("jobs").unwrap_or(0.0)
                );
                return Ok(0);
            }
            r
        }
        "ls" | "list" => {
            let l = list(&paths);
            if !json {
                if l.is_empty() {
                    println!(
                        "no SDKs imported (sable sdk import /path/to/Xcode.app --accept-apple-license)"
                    );
                }
                for r in &l {
                    println!(
                        "{}  iPhoneSimulator {} ({})  Xcode {}  {}  {}{}",
                        r.str("id").unwrap_or(""),
                        r.str("version").unwrap_or(""),
                        r.str("build").unwrap_or(""),
                        r.str("xcode_version").unwrap_or(""),
                        r.str("mode").unwrap_or(""),
                        if r.bool("ready") == Some(true) {
                            "ready"
                        } else {
                            "NOT READY"
                        },
                        r.str("problem")
                            .map(|p| format!(": {p}"))
                            .unwrap_or_default()
                    );
                }
                return Ok(0);
            }
            Json::Arr(l)
        }
        "rm" | "remove" => {
            let id = a
                .positional
                .first()
                .ok_or_else(|| Fail::Usage(USAGE.into()))?;
            let r = remove(&paths, id)?;
            if !json {
                println!("removed {id}");
                return Ok(0);
            }
            r
        }
        _ => return Err(Fail::Usage(USAGE.into())),
    };
    println!("{}", out.pretty());
    Ok(0)
}
