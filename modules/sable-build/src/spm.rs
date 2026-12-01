//! Swift packages: the dependencies of Xcode projects, SwiftPM app packages
//! and plain Swift source folders.
//!
//! Package dependencies are built the way Xcode builds them, by SwiftPM, but
//! cross-compiling from Linux: a generated wrapper package depends on every
//! package product the project uses (versions pinned by the project's own
//! Package.resolved), and `swift build --build-system native` builds its
//! closure for arm64-apple-ios-simulator with the imported SDK. The app
//! target then compiles against the resulting modules (search paths, clang
//! module maps and macro plugins taken from the wrapper's own compile command)
//! and links the package objects directly, as Xcode does. Resource bundles
//! are copied into the app with their asset catalogs, storyboards and string
//! catalogs compiled; binary xcframeworks are linked and embedded.
//!
//! A SwiftPM package (or a folder of Swift sources) becomes an app through a
//! generated Xcode project in the derived-data directory, so it goes through
//! exactly the same pipeline.
use crate::build::{self, Log, Product, Request};
use crate::detect::Input;
use crate::fsutil::{self, Tool};
use crate::sdk::Sdk;
use crate::toolchain::Toolchain;
use crate::xcode::{PackageProduct, PackageRef, Project};
use sabled::error::ApiError;
use sabled::json::Json;
use sabled::store::Paths;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub struct Env<'a> {
    pub sdk: &'a Sdk,
    pub tc: &'a Toolchain,
    pub log: &'a Log,
    pub derived: &'a Path,
    pub config: &'a str,
    pub jobs: usize,
    pub module_cache: &'a Path,
    pub deployment_target: &'a str,
}

/// What package products contribute to a target that uses them.
#[derive(Clone, Debug, Default)]
pub struct Contribution {
    pub swift_flags: Vec<String>,
    pub cc_flags: Vec<String>,
    pub objects: Vec<PathBuf>,
    pub link_flags: Vec<String>,
    pub resource_bundles: Vec<PathBuf>,
    pub embed: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct Outputs {
    pub warnings: Vec<String>,
    pub all: Contribution,
    pub products: BTreeSet<String>,
}

impl Outputs {
    pub fn for_products(&self, products: &[String]) -> Contribution {
        if products.iter().any(|p| self.products.contains(p)) {
            self.all.clone()
        } else {
            Contribution::default()
        }
    }
}

fn fail(msg: impl Into<String>) -> ApiError {
    ApiError::new(422, "build_failed", msg)
}

/// The SwiftPM identity of a package URL: its last path component without `.git`.
fn identity(url: &str) -> String {
    let last = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
    last.trim_end_matches(".git").to_string()
}

pub fn swift_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn requirement(req: &Json) -> Result<String, ApiError> {
    let kind = req.str("kind").unwrap_or("");
    let s = |k: &str| req.str(k).map(swift_string);
    Ok(match kind {
        "upToNextMajorVersion" => format!(
            "from: {}",
            s("minimumVersion").ok_or_else(|| fail("package requirement lacks minimumVersion"))?
        ),
        "upToNextMinorVersion" => format!(
            ".upToNextMinor(from: {})",
            s("minimumVersion").unwrap_or_default()
        ),
        "exactVersion" => format!("exact: {}", s("version").unwrap_or_default()),
        "versionRange" => format!(
            "{}..<{}",
            s("minimumVersion").unwrap_or_default(),
            s("maximumVersion").unwrap_or_default()
        ),
        "branch" => format!("branch: {}", s("branch").unwrap_or_default()),
        "revision" => format!("revision: {}", s("revision").unwrap_or_default()),
        other => {
            return Err(fail(format!(
                "unsupported package requirement kind {other:?}"
            )));
        }
    })
}

/// Local package directories with the products their manifests declare
/// (a light scan of `.library(name: "X"` in Package.swift).
fn declared_products(dir: &Path) -> Vec<String> {
    let mut out = scanned_products(dir);
    // Products the manifest computes (names built in Swift) are not in its
    // text; SwiftPM evaluates the manifest and lists them.
    if let Ok(o) = std::process::Command::new("swift")
        .args(["package", "--package-path"])
        .arg(dir)
        .arg("dump-package")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        && let Ok(j) = Json::parse(&String::from_utf8_lossy(&o.stdout))
    {
        for p in j
            .get("products")
            .map(|p| p.as_array().to_vec())
            .unwrap_or_default()
        {
            if let Some(n) = p.str("name")
                && !out.iter().any(|x| x == n)
            {
                out.push(n.to_string());
            }
        }
    }
    out
}

/// Library product names written literally in a package manifest.
fn scanned_products(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("Package.swift")).unwrap_or_default();
    let mut out = Vec::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find(".library(") {
        rest = &rest[i + 9..];
        if let Some(n) = rest.find("name:") {
            let after = rest[n + 5..].trim_start();
            if let Some(stripped) = after.strip_prefix('"')
                && let Some(end) = stripped.find('"')
            {
                out.push(stripped[..end].to_string());
            }
        }
    }
    out
}

fn package_resolved(input: &Input) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = match input {
        Input::Workspace(ws) => vec![ws.join("xcshareddata/swiftpm/Package.resolved")],
        Input::Project(p) => {
            vec![p.join("project.xcworkspace/xcshareddata/swiftpm/Package.resolved")]
        }
        Input::Package(d) => vec![d.join("Package.resolved")],
    };
    candidates.into_iter().find(|p| p.is_file())
}

/// Common `swift build` arguments for the iOS simulator.
fn swift_build_args(env: &Env, scratch: &Path, whole_module: bool) -> Vec<String> {
    let mut a = vec![
        "build".to_string(),
        "--build-system".into(),
        "native".into(),
        "--scratch-path".into(),
        scratch.display().to_string(),
        "--triple".into(),
        format!("arm64-apple-ios{}-simulator", env.deployment_target),
        "--sdk".into(),
        env.sdk.sdk.display().to_string(),
        "-c".into(),
        if env.config.eq_ignore_ascii_case("debug") {
            "debug".into()
        } else {
            "release".into()
        },
        "-j".into(),
        env.jobs.to_string(),
        "-Xswiftc".into(),
        "-resource-dir".into(),
        "-Xswiftc".into(),
        env.sdk.swift_resource.display().to_string(),
        "-Xswiftc".into(),
        "-Xfrontend".into(),
        "-Xswiftc".into(),
        "-enable-cross-import-overlays".into(),
        "-Xcc".into(),
        "-resource-dir".into(),
        "-Xcc".into(),
        env.sdk.clang_resource.display().to_string(),
    ];
    // Mostly remote packages compile whole-module (one frontend per module,
    // object files per source on several threads), not file by file: each
    // frontend job loads the SDK's modules again, and nine independent
    // packages cost 128 CPU-seconds per file against 29 whole-module
    // (SimpleLogin, Graviton: 9.8 s -> 4.5 s). They are dependencies nobody
    // edits. Local packages are part of the app and often a chain of modules,
    // where whole-module type checking (one thread per module) lengthens the
    // critical path (Hackers: 11.3 s per file, 22.9 s whole-module), so they
    // compile file by file as Xcode compiles them.
    if whole_module {
        a.extend([
            "-Xswiftc".into(),
            "-wmo".into(),
            "-Xswiftc".into(),
            "-num-threads".into(),
            "-Xswiftc".into(),
            env.jobs.clamp(2, 8).to_string(),
        ]);
    }
    // Share the SDK module cache with the app's own compiles (SwiftUI's
    // interfaces are compiled once per SDK and toolchain, not per build).
    a.extend([
        "-Xswiftc".into(),
        "-module-cache-path".into(),
        "-Xswiftc".into(),
        env.module_cache.display().to_string(),
    ]);
    for f in env
        .tc
        .plugin_flags()
        .into_iter()
        .chain(crate::prebuild::flags(env.module_cache))
        // Dynamic library products SwiftPM links itself: with upstream
        // ld64.lld, found first through -B (clang would otherwise take the
        // toolchain's own lld beside it, which refuses Apple platforms; an
        // absolute -use-ld path loses clang's Darwin linker arguments).
        .chain([
            "-use-ld=lld".to_string(),
            "-Xclang-linker".to_string(),
            format!(
                "-B{}",
                env.tc.ld64.parent().unwrap_or(Path::new("/")).display()
            ),
            // ...and with the SDK store's clang resources, so clang links its
            // iOS-simulator runtime (__isPlatformVersionAtLeast and friends).
            "-Xclang-linker".to_string(),
            "-resource-dir".to_string(),
            "-Xclang-linker".to_string(),
            env.sdk.clang_resource.display().to_string(),
        ])
    {
        a.push("-Xswiftc".into());
        a.push(f);
    }
    a
}

/// pkg-config files for the libraries the iOS SDK ships (libxml2, sqlite3,
/// zlib), so system-library targets compile against the SDK.
fn sdk_pkg_config(env: &Env) -> Result<PathBuf, ApiError> {
    let dir = env.derived.join("SourcePackages/pkgconfig");
    fsutil::mkdirs(&dir)?;
    let inc = env.sdk.sdk.join("usr/include");
    for (name, lib, sub, version) in [
        ("libxml-2.0", "xml2", "libxml2", "2.9.13"),
        ("sqlite3", "sqlite3", "", "3.43.2"),
        ("zlib", "z", "", "1.2.12"),
    ] {
        let cflags = if sub.is_empty() {
            format!("-I{}", inc.display())
        } else {
            format!("-I{}", inc.join(sub).display())
        };
        fsutil::write_if_changed(
            &dir.join(format!("{name}.pc")),
            format!(
                "Name: {name}\nDescription: {name} from the iOS SDK\nVersion: {version}\nCflags: {cflags}\nLibs: -l{lib}\n"
            ),
        )?;
    }
    Ok(dir)
}

fn swift_build(env: &Env, package: &Path, args: Vec<String>) -> Result<(), ApiError> {
    let mut path = std::env::var("PATH").unwrap_or_default();
    if let Some(t) = crate::toolchain::tools_dir() {
        let d = t.join("libexec/darwin-bin");
        if d.is_dir() {
            path = format!("{}:{path}", d.display());
        }
    }
    if !path
        .split(':')
        .any(|d| Path::new(d).join("libtool").is_file())
    {
        return Err(ApiError::new(
            412,
            "no_libtool",
            "building Swift packages for Apple platforms needs a Darwin libtool on PATH: install llvm (llvm-libtool-darwin) \
             and link it as `libtool`, or use the sable-build image",
        ));
    }
    let swift = if env.tc.swift.is_file() {
        env.tc.swift.clone()
    } else {
        PathBuf::from("swift")
    };
    let pc = sdk_pkg_config(env)?;
    Tool::new(&swift, "Swift package build")
        // Manifests are evaluated on this Linux host, so `#if os(Linux)`
        // system-library targets ask pkg-config; answer with the SDK's
        // libraries, never the host's.
        .env("PKG_CONFIG_LIBDIR", &pc)
        // SwiftPM reads .pc files itself, PKG_CONFIG_PATH first.
        .env("PKG_CONFIG_PATH", &pc)
        .args(args)
        .arg("--package-path")
        .arg(package)
        .env("PATH", path)
        .run(env.log.verbose)
        .map(|_| ())
}

/// The swiftc arguments SwiftPM used for `module`, from its llbuild manifest.
fn compile_args(scratch: &Path, config: &str, module: &str) -> Vec<String> {
    let yaml = std::fs::read_to_string(scratch.join(format!("{config}.yaml"))).unwrap_or_default();
    let marker = format!("\"-module-name\",\"{module}\"");
    for line in yaml.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("args: ")
            && rest.contains(&marker)
            && let Ok(Json::Arr(a)) = Json::parse(rest)
        {
            return a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }
    }
    Vec::new()
}

/// Search paths, clang module maps and macro plugins from a swiftc command.
fn harvest_flags(args: &[String]) -> (Vec<String>, Vec<String>) {
    let mut swift = Vec::new();
    let mut cc = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = args.get(i + 1).cloned();
        match a {
            "-I" | "-F" | "-load-plugin-executable" | "-load-plugin-library" | "-plugin-path" => {
                if let Some(n) = next {
                    swift.push(a.to_string());
                    swift.push(n.clone());
                    if a == "-I" {
                        cc.push(format!("-I{n}"));
                    } else if a == "-F" {
                        cc.push(format!("-F{n}"));
                    }
                }
                i += 2;
                continue;
            }
            "-Xcc" => {
                // `-Xcc -I -Xcc DIR` (SwiftPM's form for C targets' include dirs).
                if matches!(next.as_deref(), Some("-I" | "-F"))
                    && args.get(i + 2).map(String::as_str) == Some("-Xcc")
                    && let Some(dir) = args.get(i + 3)
                {
                    let flag = format!("{}{dir}", next.as_deref().unwrap_or("-I"));
                    swift.push("-Xcc".into());
                    swift.push(flag.clone());
                    cc.push(flag);
                    i += 4;
                    continue;
                }
                if let Some(n) = next {
                    let keep = n.starts_with("-fmodule-map-file=")
                        || n.starts_with("-I")
                        || n.starts_with("-D")
                        || n.starts_with("-F");
                    if keep {
                        swift.push("-Xcc".into());
                        swift.push(n.clone());
                        cc.push(n);
                    }
                }
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    (swift, cc)
}

fn collect_outputs(
    env: &Env,
    scratch: &Path,
    exclude: &[&str],
    out: &mut Outputs,
) -> Result<(), ApiError> {
    let config = if env.config.eq_ignore_ascii_case("debug") {
        "debug"
    } else {
        "release"
    };
    let bin = scratch.join(format!("arm64-apple-ios-simulator/{config}"));
    if !bin.is_dir() {
        return Err(fail(format!(
            "SwiftPM produced no build directory at {}",
            bin.display()
        )));
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(&bin)
        .map_err(fsutil::io(&bin))?
        .flatten()
        .map(|e| e.path())
        .collect();
    for e in &entries {
        let name = fsutil::file_name(e);
        if name.ends_with(".build") && !exclude.iter().any(|x| name == format!("{x}.build")) {
            for f in fsutil::walk_files(e) {
                if fsutil::ext(&f) == "o" {
                    out.all.objects.push(f);
                }
            }
        }
        if name.ends_with(".bundle") && !exclude.iter().any(|x| name.contains(x)) {
            out.all.resource_bundles.push(e.clone());
        }
    }
    out.all.objects.sort();
    // Binary targets: xcframeworks SwiftPM downloaded or found.
    let artifacts = scratch.join("artifacts");
    let mut stack = vec![artifacts];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if fsutil::ext(&p) == "xcframework" {
                match build::xcframework_slice(&p)? {
                    Some((slice, lib)) => {
                        if fsutil::ext(&lib) == "framework" {
                            out.all
                                .swift_flags
                                .extend(["-F".into(), slice.display().to_string()]);
                            out.all.cc_flags.push(format!("-F{}", slice.display()));
                            out.all.link_flags.extend([
                                "-F".into(),
                                slice.display().to_string(),
                                "-framework".into(),
                                fsutil::stem(&lib),
                            ]);
                            if is_dynamic(&lib.join(fsutil::stem(&lib))) {
                                out.all.embed.push(lib);
                            }
                        } else {
                            out.all.link_flags.push(lib.display().to_string());
                            if let Some(h) = slice
                                .join("Headers")
                                .is_dir()
                                .then(|| slice.join("Headers"))
                            {
                                out.all.cc_flags.push(format!("-I{}", h.display()));
                            }
                        }
                    }
                    None => out.warnings.push(format!(
                        "{} has no ios-arm64 simulator slice; not linked",
                        p.display()
                    )),
                }
            } else if p.is_dir() {
                stack.push(p);
            }
        }
    }
    Ok(())
}

fn is_dynamic(binary: &Path) -> bool {
    std::fs::read(binary)
        .map(|d| {
            d.len() > 16
                && d[..4] == [0xcf, 0xfa, 0xed, 0xfe]
                && u32::from_le_bytes(d[12..16].try_into().unwrap()) == 6
        })
        .unwrap_or(false)
}

/// Remove built package products (and the stamps that skip rebuilding them),
/// keeping resolved checkouts: what `sable build --clean` does to packages.
pub fn clean(derived: &Path) -> Result<(), ApiError> {
    let root = derived.join("SourcePackages");
    fsutil::remove(&root.join("build/arm64-apple-ios-simulator"))?;
    if let Ok(entries) = std::fs::read_dir(&root) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("sable-packages-") && name.ends_with(".stamp") {
                fsutil::remove(&e.path())?;
            }
        }
    }
    Ok(())
}

/// The path of a `.package(path: "...")` line.
fn local_path(line: &str) -> Option<PathBuf> {
    let rest = line.strip_prefix(".package(path: \"")?;
    let end = rest.rfind('"')?;
    Some(PathBuf::from(
        rest[..end].replace("\\\"", "\"").replace("\\\\", "\\"),
    ))
}

/// The generated wrapper package that depends on the project's package
/// products (and the project's Package.resolved, so versions match Xcode's).
fn write_wrapper(
    env: &Env,
    wrapper: &Path,
    input: &Input,
    deps: &BTreeMap<String, String>,
    products: &[(String, String)],
) -> Result<(), ApiError> {
    let manifest = format!(
        "// swift-tools-version: 5.9\n// Generated by sable build: the Swift package products this project uses.\nimport PackageDescription\n\nlet package = Package(\n    name: \"SableDeps\",\n    platforms: [.iOS({})],\n    dependencies: [\n        {}\n    ],\n    targets: [\n        .target(name: \"SableDeps\", dependencies: [\n            {}\n        ], path: \"Sources\")\n    ]\n)\n",
        swift_string(env.deployment_target),
        deps.values()
            .cloned()
            .collect::<Vec<_>>()
            .join(",\n        "),
        products
            .iter()
            .map(|(p, i)| format!(
                ".product(name: {}, package: {})",
                swift_string(p),
                swift_string(i)
            ))
            .collect::<Vec<_>>()
            .join(",\n            ")
    );
    fsutil::write_if_changed(&wrapper.join("Package.swift"), manifest)?;
    fsutil::write_if_changed(
        &wrapper.join("Sources/SableDeps.swift"),
        "// Generated by sable build.\n",
    )?;
    if let Some(resolved) = package_resolved(input) {
        let target = wrapper.join("Package.resolved");
        if !target.is_file() || fsutil::newest_mtime(&resolved) > fsutil::newest_mtime(&target) {
            std::fs::copy(&resolved, &target).map_err(fsutil::io(&resolved))?;
        }
    }
    Ok(())
}

/// `swift package resolve` for the wrapper (fetches the packages).
fn swift_resolve(env: &Env, wrapper: &Path, scratch: &Path) -> Result<(), ApiError> {
    let swift = if env.tc.swift.is_file() {
        env.tc.swift.clone()
    } else {
        PathBuf::from("swift")
    };
    Tool::new(&swift, "Swift package resolve")
        .args(["package", "--package-path"])
        .arg(wrapper)
        .arg("--scratch-path")
        .arg(scratch)
        .arg("resolve")
        .run(env.log.verbose)
        .map(|_| ())
}

/// Resolve first so resource discovery sees SwiftPM's remote checkouts too.
fn prepare_resources(
    env: &Env,
    package: &Path,
    scratch: &Path,
    locals: &[PathBuf],
    warnings: &mut Vec<String>,
) -> Result<BTreeMap<PathBuf, PathBuf>, ApiError> {
    swift_resolve(env, package, scratch)?;
    let checkouts = scratch.join("checkouts");
    let checkouts: Vec<_> = if checkouts.is_dir() {
        std::fs::read_dir(&checkouts)
            .map_err(fsutil::io(&checkouts))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect()
    } else {
        Vec::new()
    };
    let swift = if env.tc.swift.is_file() {
        env.tc.swift.as_path()
    } else {
        Path::new("swift")
    };
    crate::pkgres::apply(swift, env.derived, locals, &checkouts, warnings)
}

pub fn build_for_xcode(
    env: &Env,
    projects: &[Project],
    input: &Input,
    wanted: &[(usize, PackageProduct)],
) -> Result<Outputs, ApiError> {
    let mut out = Outputs::default();
    // Package references across the projects, by id.
    let mut refs: BTreeMap<String, PackageRef> = BTreeMap::new();
    let mut locals: Vec<PathBuf> = Vec::new();
    for p in projects {
        for r in p.packages() {
            match &r {
                PackageRef::Remote { id, .. } => {
                    refs.insert(id.clone(), r.clone());
                }
                PackageRef::Local { id, path } => {
                    refs.insert(id.clone(), r.clone());
                    locals.push(path.clone());
                }
            }
        }
        locals.extend(p.group_packages());
    }
    locals.sort();
    locals.dedup();
    // Each wanted product → (package dependency line, identity).
    let mut deps: BTreeMap<String, String> = BTreeMap::new();
    let mut products: Vec<(String, String)> = Vec::new();
    // Products named without a package and found in no local package: Xcode
    // looks them up in every package of the project; so do we, after resolving.
    let mut unresolved: Vec<String> = Vec::new();
    for (_, pp) in wanted {
        if pp.plugin {
            out.warnings.push(format!(
                "build tool plugin {} is not run by sable build",
                pp.product
            ));
            continue;
        }
        // A product may point at a package reference object that is not in the
        // project's packageReferences list; Xcode still resolves it.
        let orphan = pp
            .package
            .as_ref()
            .filter(|id| !refs.contains_key(*id))
            .and_then(|id| projects.iter().find_map(|p| p.package(id)));
        let (ident, line) = match pp
            .package
            .as_ref()
            .and_then(|id| refs.get(id))
            .or(orphan.as_ref())
        {
            Some(PackageRef::Remote {
                url,
                requirement: req,
                ..
            }) => (
                identity(url),
                format!(
                    ".package(url: {}, {})",
                    swift_string(url),
                    requirement(req)?
                ),
            ),
            Some(PackageRef::Local { path, .. }) => (
                fsutil::file_name(path),
                format!(
                    ".package(path: {})",
                    swift_string(&path.display().to_string())
                ),
            ),
            None => {
                let Some(found) = locals
                    .iter()
                    .find(|d| scanned_products(d).contains(&pp.product))
                    .or_else(|| {
                        locals
                            .iter()
                            .find(|d| declared_products(d).contains(&pp.product))
                    })
                else {
                    unresolved.push(pp.product.clone());
                    continue;
                };
                (
                    fsutil::file_name(found),
                    format!(
                        ".package(path: {})",
                        swift_string(&found.display().to_string())
                    ),
                )
            }
        };
        deps.insert(ident.clone(), line);
        products.push((pp.product.clone(), ident));
    }
    let root = env.derived.join("SourcePackages");
    let wrapper = root.join("SableDeps");
    let scratch = root.join("build");
    if !unresolved.is_empty() {
        for r in refs.values() {
            if let PackageRef::Remote {
                url,
                requirement: req,
                ..
            } = r
            {
                deps.entry(identity(url)).or_insert(format!(
                    ".package(url: {}, {})",
                    swift_string(url),
                    requirement(req)?
                ));
            }
        }
        write_wrapper(env, &wrapper, input, &deps, &products)?;
        swift_resolve(env, &wrapper, &scratch)?;
        let checkouts: Vec<PathBuf> = std::fs::read_dir(scratch.join("checkouts"))
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        for product in unresolved {
            let dir = checkouts
                .iter()
                .find(|d| scanned_products(d).contains(&product))
                .or_else(|| checkouts.iter().find(|d| declared_products(d).contains(&product)))
                .ok_or_else(|| {
                    fail(format!(
                        "package product {product} is not provided by any package of the project (local or remote)"
                    ))
                })?;
            products.push((product, identity(&fsutil::file_name(dir))));
        }
    }
    products.sort();
    products.dedup();
    if products.is_empty() {
        return Ok(out);
    }
    env.log.step(format!(
        "  Swift packages: {} package(s), products {}",
        deps.len(),
        products
            .iter()
            .map(|p| p.0.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    // Up to date when the wrapper (packages, versions, flags) is unchanged and
    // no local package file changed since the last successful package build.
    let args = {
        let remote = deps
            .values()
            .filter(|l| l.starts_with(".package(url"))
            .count();
        let mut a = swift_build_args(env, &scratch, remote * 2 > deps.len());
        a.push("--target".into());
        a.push("SableDeps".into());
        a
    };
    let key = crate::sha::hex(&crate::sha::sha256(
        format!("{deps:?}\n{products:?}\n{}", args.join(" ")).as_bytes(),
    ));
    let stamp = root.join(format!("sable-packages-{}.stamp", env.config));
    let stamp_time = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok();
    let fresh = std::fs::read_to_string(&stamp).ok().as_deref() == Some(key.as_str())
        && stamp_time.is_some()
        && locals
            .iter()
            .filter(|d| deps.values().any(|l| l.contains(&d.display().to_string())))
            .all(|d| fsutil::newest_mtime(d).is_none_or(|t| Some(t) <= stamp_time));
    if fresh {
        env.log.step("  Swift packages are up to date");
    } else {
        write_wrapper(env, &wrapper, input, &deps, &products)?;
        let local_paths: Vec<PathBuf> = deps.values().filter_map(|l| local_path(l)).collect();
        let mirrors = prepare_resources(env, &wrapper, &scratch, &local_paths, &mut out.warnings)?;
        if !mirrors.is_empty() {
            let mirrored: BTreeMap<String, String> = deps
                .iter()
                .map(|(k, l)| {
                    let line = local_path(l)
                        .and_then(|p| mirrors.get(&std::fs::canonicalize(&p).unwrap_or(p)))
                        .map(|m| {
                            format!(".package(path: {})", swift_string(&m.display().to_string()))
                        })
                        .unwrap_or_else(|| l.clone());
                    (k.clone(), line)
                })
                .collect();
            write_wrapper(env, &wrapper, input, &mirrored, &products)?;
        }
        swift_build(env, &wrapper, args)?;
        fsutil::write(&stamp, &key)?;
    }
    let config = if env.config.eq_ignore_ascii_case("debug") {
        "debug"
    } else {
        "release"
    };
    let (swift, cc) = harvest_flags(&compile_args(&scratch, config, "SableDeps"));
    out.all.swift_flags.extend(swift);
    out.all.cc_flags.extend(cc);
    collect_outputs(env, &scratch, &["SableDeps"], &mut out)?;
    compile_bundles(env, &scratch, None, &mut out)?;
    out.products = products.into_iter().map(|p| p.0).collect();
    Ok(out)
}

/// Resource bundles from SwiftPM contain raw asset catalogs, storyboards and
/// string catalogs on Linux; compile them in place as Xcode would.
fn compile_bundles(
    env: &Env,
    scratch: &Path,
    root_package: Option<&Path>,
    out: &mut Outputs,
) -> Result<(), ApiError> {
    let staged = env.derived.join("SourcePackages/bundles");
    let mut result = Vec::new();
    for b in &out.all.resource_bundles {
        let dest = staged.join(fsutil::file_name(b));
        crate::pkgres::stage_bundle(b, &dest, scratch, root_package)?;
        let mut items = Vec::new();
        let mut remove = Vec::new();
        for entry in std::fs::read_dir(&dest)
            .map_err(fsutil::io(&dest))?
            .flatten()
        {
            let p = entry.path();
            let e = fsutil::ext(&p);
            if matches!(
                e.as_str(),
                "xcassets" | "storyboard" | "xib" | "xcstrings" | "xcdatamodeld" | "xcdatamodel"
            ) {
                items.push(crate::xcode::FileItem {
                    path: p.clone(),
                    region: None,
                    file_type: String::new(),
                    package_product: None,
                    attributes: Vec::new(),
                    compiler_flags: None,
                    built_product: false,
                    sdk_relative: false,
                });
                remove.push(p);
            }
        }
        if !items.is_empty() {
            let work = env
                .derived
                .join("SourcePackages/bundle-work")
                .join(fsutil::file_name(b));
            let src_copies: Vec<crate::xcode::FileItem> = items
                .iter()
                .map(|i| {
                    let copy = work.join("src").join(fsutil::file_name(&i.path));
                    let _ = fsutil::copy_tree(&i.path, &copy, &|_| false);
                    crate::xcode::FileItem {
                        path: copy,
                        ..i.clone()
                    }
                })
                .collect();
            for r in &remove {
                fsutil::remove(r)?;
            }
            let res = crate::resources::process(
                &crate::resources::Context {
                    bundle: &dest,
                    work: &work,
                    deployment_target: env.deployment_target,
                    module: fsutil::stem(b).rsplit('_').next().unwrap_or(""),
                    app_icon: None,
                    accent_color: None,
                    actool: env.tc.actool.as_deref(),
                    development_region: "en",
                    verbose: env.log.verbose,
                },
                &src_copies,
            )?;
            out.warnings.extend(res.warnings);
        }
        // Xcode gives package resource bundles an Info.plist; CoreUI needs the
        // bundle identifier to find the bundle's asset catalog.
        let plist = dest.join("Info.plist");
        let mut info = if plist.is_file() {
            crate::plistw::Plist::parse(&fsutil::read(&plist)?)
                .map_err(|e| fail(format!("{}: {e}", plist.display())))?
        } else {
            crate::plistw::Plist::dict()
        };
        // SwiftPM can emit only CFBundleDevelopmentRegion for localized targets.
        if !info.contains("CFBundleIdentifier") {
            let name = fsutil::stem(b);
            let (pkg, target) = name
                .split_once('_')
                .unwrap_or((name.as_str(), name.as_str()));
            let defaults = crate::plistw::Plist::dict()
                .set("CFBundleDevelopmentRegion", "en")
                .set(
                    "CFBundleIdentifier",
                    format!("{}.{target}.resources", pkg.to_lowercase()),
                )
                .set("CFBundleInfoDictionaryVersion", "6.0")
                .set("CFBundleName", name.as_str())
                .set("CFBundlePackageType", "BNDL")
                .set(
                    "CFBundleSupportedPlatforms",
                    vec![crate::plistw::Plist::from("iPhoneSimulator")],
                )
                .set("DTPlatformName", "iphonesimulator")
                .set("DTPlatformVersion", env.sdk.version.as_str())
                .set("DTSDKName", format!("iphonesimulator{}", env.sdk.version))
                .set("MinimumOSVersion", env.deployment_target);
            crate::infoplist::merge(&mut info, &defaults);
            fsutil::write(&plist, info.to_xml())?;
        }
        result.push(dest);
    }
    out.all.resource_bundles = result;
    Ok(())
}

// ------------------------------------------------------------------ app packages

/// xtool.yml (xtool-org/xtool's app description), when present.
fn xtool_config(dir: &Path) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for name in ["xtool.yml", "xtool.yaml"] {
        if let Ok(t) = std::fs::read_to_string(dir.join(name)) {
            for line in t.lines() {
                if line.starts_with(' ') || line.starts_with('-') {
                    continue;
                }
                if let Some((k, v)) = line.split_once(':') {
                    m.insert(
                        k.trim().to_string(),
                        v.trim().trim_matches('"').trim_matches('\'').to_string(),
                    );
                }
            }
        }
    }
    m
}

/// An app from a SwiftPM package (its executable target, or the product named
/// in xtool.yml) or from a folder of Swift sources.
pub fn build_package_app(
    paths: &Paths,
    req: &Request,
    log: &Log,
    sdk: &Sdk,
    tc: &Toolchain,
    dir: &Path,
) -> Result<Product, ApiError> {
    let name = fsutil::file_name(dir)
        .trim_end_matches(".swiftpm")
        .to_string();
    let derived = build::derived_dir(paths, req, dir);
    let xt = xtool_config(dir);
    let is_package = dir.join("Package.swift").is_file();
    let module_cache = build::module_cache(paths, sdk, tc);
    let jobs = req.jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    });
    let config = req.configuration.clone().unwrap_or_else(|| "Debug".into());
    let dt = xt
        .get("minimumOSVersion")
        .cloned()
        .unwrap_or_else(|| "17.0".into());
    let mut warnings = Vec::new();
    // Sources for the generated app target.
    let (product, objects_dir, sources_dir) = if is_package {
        let desc = Tool::new(&tc.swift, "swift package describe")
            .args(["package", "--package-path"])
            .arg(dir)
            .args(["describe", "--type", "json"])
            .run(false)?;
        let j = Json::parse(&desc).map_err(|e| fail(format!("swift package describe: {e}")))?;
        let exes: Vec<String> = j
            .get("targets")
            .map(|t| {
                t.as_array()
                    .iter()
                    .filter(|t| t.str("type") == Some("executable"))
                    .filter_map(|t| t.str("name").map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let wanted = req.target.clone().or_else(|| xt.get("product").cloned());
        let exe = match wanted {
            Some(w) => w,
            None if exes.len() == 1 => exes[0].clone(),
            None if exes.is_empty() => {
                return Err(ApiError::invalid(format!(
                    "{} has no executable target to turn into an app. Add one (with an @main App), or an xtool.yml naming the product",
                    dir.display()
                )));
            }
            None => {
                return Err(ApiError::invalid(format!(
                    "several executable targets ({}); pass --target",
                    exes.join(", ")
                )));
            }
        };
        let env = Env {
            sdk,
            tc,
            log,
            derived: &derived,
            config: &config,
            jobs,
            module_cache: &module_cache,
            deployment_target: &dt,
        };
        let scratch = derived.join("SourcePackages/build");
        log.step(format!("  swift build (native): target {exe}"));
        let mut args = swift_build_args(&env, &scratch, false);
        args.push("--target".into());
        args.push(exe.clone());
        let dir = std::fs::canonicalize(dir).map_err(fsutil::io(dir))?;
        let mirrors = prepare_resources(
            &env,
            &dir,
            &scratch,
            std::slice::from_ref(&dir),
            &mut warnings,
        )?;
        swift_build(&env, mirrors.get(&dir).unwrap_or(&dir), args)?;
        let mut out = Outputs::default();
        collect_outputs(&env, &scratch, &[], &mut out)?;
        compile_bundles(
            &env,
            &scratch,
            Some(mirrors.get(&dir).unwrap_or(&dir)),
            &mut out,
        )?;
        warnings.extend(out.warnings.clone());
        let yaml_args = compile_args(
            &scratch,
            if config.eq_ignore_ascii_case("debug") {
                "debug"
            } else {
                "release"
            },
            &exe,
        );
        // SwiftPM renames an executable target's entry point to `<module>_main`
        // (so tests can link it); the app links it with `-alias`.
        let manifest = std::fs::read_to_string(scratch.join(format!(
            "{}.yaml",
            if config.eq_ignore_ascii_case("debug") {
                "debug"
            } else {
                "release"
            }
        )))
        .unwrap_or_default();
        let entry = yaml_args
            .windows(2)
            .any(|w| w[0] == "-Xfrontend" && w[1] == "-entry-point-function-name")
            || manifest.contains(&format!(
                "\"-entry-point-function-name\",\"-Xfrontend\",\"{exe}_main\""
            ));
        (Some((exe, out, entry)), None, None::<PathBuf>)
    } else {
        (None, None::<PathBuf>, Some(dir.to_path_buf()))
    };
    let _ = objects_dir;
    let info = xt.get("infoPath").map(|p| dir.join(p)).or_else(|| {
        [dir.join("Info.plist"), dir.join("Resources/Info.plist")]
            .into_iter()
            .find(|p| p.is_file())
    });
    let info_plist = info
        .as_ref()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|d| crate::plistw::Plist::parse(&d).ok());
    let from_info = |k: &str| {
        info_plist
            .as_ref()
            .and_then(|p| p.str(k))
            .filter(|v| !v.contains('$') && !v.is_empty())
            .map(str::to_string)
    };
    let product_name = product
        .as_ref()
        .map(|p| p.0.clone())
        .or_else(|| from_info("CFBundleExecutable"))
        .unwrap_or_else(|| name.clone());
    let bundle_id = xt
        .get("bundleID")
        .cloned()
        .or_else(|| from_info("CFBundleIdentifier"))
        .unwrap_or_else(|| {
            format!(
                "dev.sable.{}",
                crate::settings::c99ext(&product_name).replace('_', "-")
            )
        });
    // Generated project.
    let gendir = derived.join("Generated");
    let proj_dir = gendir.join(format!("{product_name}.xcodeproj"));
    let sync_root = sources_dir
        .clone()
        .unwrap_or_else(|| gendir.join("Resources"));
    if sources_dir.is_none() {
        fsutil::mkdirs(&sync_root)?;
        // Resources listed in xtool.yml and an asset catalog / icon at the package root.
        for cand in ["Resources", "Assets.xcassets"] {
            let p = dir.join(cand);
            if p.exists() {
                let dest = sync_root.join(cand);
                fsutil::remove(&dest)?;
                fsutil::copy_tree(&p, &dest, &|_| false)?;
            }
        }
    }
    let mut extra = String::new();
    if let Some((exe, out, entry)) = &product {
        let mut objs = out.all.objects.clone();
        objs.sort();
        let list = gendir.join("package-objects.txt");
        fsutil::write_if_changed(
            &list,
            objs.iter()
                .map(|o| o.display().to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )?;
        extra.push_str(&format!(
            "\t\t\t\tOTHER_LDFLAGS = \"-filelist {}{}\";\n",
            list.display(),
            if *entry {
                format!(" -alias _{exe}_main _main")
            } else {
                String::new()
            }
        ));
    }
    if let Some(i) = &info {
        extra.push_str(&format!("\t\t\t\tINFOPLIST_FILE = \"{}\";\n", i.display()));
    }
    if let Some(e) = xt.get("entitlementsPath") {
        extra.push_str(&format!(
            "\t\t\t\tCODE_SIGN_ENTITLEMENTS = \"{}\";\n",
            dir.join(e).display()
        ));
    }
    let has_catalog = sync_root.join("Assets.xcassets").is_dir()
        || fsutil::walk_files(&sync_root)
            .iter()
            .any(|f| f.to_string_lossy().contains(".xcassets/"));
    if has_catalog {
        extra.push_str("\t\t\t\tASSETCATALOG_COMPILER_APPICON_NAME = AppIcon;\n\t\t\t\tASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME = AccentColor;\n");
    }
    let pbx = generated_pbxproj(&product_name, &sync_root, &bundle_id, &dt, &extra);
    fsutil::write_if_changed(&proj_dir.join("project.pbxproj"), pbx)?;
    let mut r = req.clone();
    r.path = proj_dir.clone();
    r.target = Some(product_name.clone());
    r.scheme = None;
    r.derived_data = Some(derived.clone());
    r.output = None;
    let mut p = build::build_generated(paths, &r, log, sdk, tc, &proj_dir)?;
    // Package resource bundles go next to the executable.
    if let Some((_, out, _)) = &product {
        for b in &out.all.resource_bundles {
            let dest = p.app.join(fsutil::file_name(b));
            fsutil::remove(&dest)?;
            fsutil::copy_tree(b, &dest, &|_| false)?;
        }
        if !out.all.resource_bundles.is_empty() {
            crate::sign::sign_bundle(&p.app, None)?;
        }
    }
    p.input = if is_package {
        "swiftpm".into()
    } else {
        "sources".into()
    };
    p.project = dir.to_path_buf();
    p.warnings.splice(0..0, warnings);
    Ok(p)
}

fn generated_pbxproj(
    name: &str,
    sync_root: &Path,
    bundle_id: &str,
    dt: &str,
    extra: &str,
) -> String {
    let settings = format!(
        "\t\t\t\tCODE_SIGN_STYLE = Automatic;\n\t\t\t\tCURRENT_PROJECT_VERSION = 1;\n\t\t\t\tGENERATE_INFOPLIST_FILE = YES;\n\t\t\t\tINFOPLIST_KEY_UIApplicationSceneManifest_Generation = YES;\n\t\t\t\tINFOPLIST_KEY_UILaunchScreen_Generation = YES;\n\t\t\t\tINFOPLIST_KEY_UIApplicationSupportsIndirectInputEvents = YES;\n\t\t\t\tIPHONEOS_DEPLOYMENT_TARGET = {dt};\n\t\t\t\tLD_RUNPATH_SEARCH_PATHS = \"$(inherited) @executable_path/Frameworks\";\n\t\t\t\tMARKETING_VERSION = 1.0;\n\t\t\t\tPRODUCT_BUNDLE_IDENTIFIER = \"{bundle_id}\";\n\t\t\t\tPRODUCT_NAME = \"$(TARGET_NAME)\";\n\t\t\t\tSDKROOT = iphoneos;\n\t\t\t\tSWIFT_VERSION = 5.0;\n\t\t\t\tTARGETED_DEVICE_FAMILY = \"1,2\";\n{extra}"
    );
    format!(
        r#"// !$*UTF8*$!
// Generated by sable build for {name}.
{{
	archiveVersion = 1;
	objectVersion = 77;
	objects = {{
		A0000000000000000000000A = {{isa = PBXFileReference; explicitFileType = wrapper.application; path = "{name}.app"; sourceTree = BUILT_PRODUCTS_DIR; }};
		A0000000000000000000000B = {{isa = PBXFileSystemSynchronizedRootGroup; path = "{root}"; sourceTree = "<absolute>"; }};
		A0000000000000000000000C = {{isa = PBXGroup; children = (A0000000000000000000000B, A0000000000000000000000D); sourceTree = "<group>"; }};
		A0000000000000000000000D = {{isa = PBXGroup; children = (A0000000000000000000000A); name = Products; sourceTree = "<group>"; }};
		A0000000000000000000000E = {{isa = PBXSourcesBuildPhase; files = (); }};
		A0000000000000000000000F = {{isa = PBXResourcesBuildPhase; files = (); }};
		A00000000000000000000010 = {{isa = PBXNativeTarget; buildConfigurationList = A00000000000000000000013; buildPhases = (A0000000000000000000000E, A0000000000000000000000F); dependencies = (); fileSystemSynchronizedGroups = (A0000000000000000000000B); name = "{name}"; productName = "{name}"; productReference = A0000000000000000000000A; productType = "com.apple.product-type.application"; }};
		A00000000000000000000011 = {{isa = PBXProject; buildConfigurationList = A00000000000000000000014; mainGroup = A0000000000000000000000C; productRefGroup = A0000000000000000000000D; projectDirPath = ""; targets = (A00000000000000000000010); }};
		A00000000000000000000015 = {{isa = XCBuildConfiguration; buildSettings = {{
{settings}			}}; name = Debug; }};
		A00000000000000000000016 = {{isa = XCBuildConfiguration; buildSettings = {{
{settings}				SWIFT_COMPILATION_MODE = wholemodule;
			}}; name = Release; }};
		A00000000000000000000017 = {{isa = XCBuildConfiguration; buildSettings = {{ SWIFT_ACTIVE_COMPILATION_CONDITIONS = DEBUG; SWIFT_OPTIMIZATION_LEVEL = "-Onone"; ENABLE_TESTABILITY = YES; }}; name = Debug; }};
		A00000000000000000000018 = {{isa = XCBuildConfiguration; buildSettings = {{ SWIFT_OPTIMIZATION_LEVEL = "-O"; }}; name = Release; }};
		A00000000000000000000013 = {{isa = XCConfigurationList; buildConfigurations = (A00000000000000000000015, A00000000000000000000016); defaultConfigurationName = Debug; }};
		A00000000000000000000014 = {{isa = XCConfigurationList; buildConfigurations = (A00000000000000000000017, A00000000000000000000018); defaultConfigurationName = Debug; }};
	}};
	rootObject = A00000000000000000000011;
}}
"#,
        root = sync_root.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requirements_and_identity() {
        assert_eq!(
            identity("https://github.com/onevcat/Kingfisher.git"),
            "Kingfisher"
        );
        let r = Json::obj()
            .set("kind", "upToNextMajorVersion")
            .set("minimumVersion", "8.0.0");
        assert_eq!(requirement(&r).unwrap(), "from: \"8.0.0\"");
        let (swift, cc) = harvest_flags(&[
            "-I".into(),
            "/b/Modules".into(),
            "-Xcc".into(),
            "-fmodule-map-file=/b/X.build/module.modulemap".into(),
            "-Xcc".into(),
            "-g".into(),
            "-load-plugin-executable".into(),
            "/h/M-tool#M".into(),
        ]);
        assert_eq!(swift.len(), 6);
        assert_eq!(
            cc,
            vec![
                "-I/b/Modules".to_string(),
                "-fmodule-map-file=/b/X.build/module.modulemap".to_string()
            ]
        );
    }
}
