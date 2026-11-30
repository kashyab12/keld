//! `sable build`: turn a project into a signed iOS Simulator .app.
//!
//! The pipeline mirrors what Xcode's build system does for an iphonesimulator
//! arm64 build, step for step, with open tools: resolve the scheme and its
//! target graph, evaluate build settings, build Swift package dependencies,
//! then per target compile Swift (swiftc) and C/Objective-C (clang), link
//! (upstream ld64.lld), and for bundles process Info.plist, compile and copy
//! resources, embed frameworks and extensions, and sign ad hoc.
use crate::detect::{self, Input};
use crate::fsutil::{self, Tool};
use crate::infoplist;
use crate::plistw::Plist;
use crate::resources;
use crate::sdk::{self, Sdk};
use crate::settings::{self, Level, Settings};
use crate::sign;
use crate::spm;
use crate::toolchain::{self, Toolchain};
use crate::xcode::{self, FileItem, Phase, Project, Scheme, Target};
use sabled::error::ApiError;
use sabled::json::Json;
use sabled::store::Paths;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const ARCH: &str = "arm64";

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub path: PathBuf,
    pub scheme: Option<String>,
    pub target: Option<String>,
    pub configuration: Option<String>,
    pub sdk: Option<String>,
    pub output: Option<PathBuf>,
    pub derived_data: Option<PathBuf>,
    pub clean: bool,
    pub jobs: Option<usize>,
    pub skip_scripts: bool,
    pub verbose: bool,
    pub quiet: bool,
}

/// The iOS runtime a built app runs on when the caller names no phone: an
/// imported runtime of the SDK's version, else the newest imported one.
/// The built-in sable-profile runtime runs only apps written against Sable's
/// UIKit subset, never an app built from an Xcode project or package.
pub fn runtime_for(paths: &Paths, sdk_id: &str) -> Option<String> {
    sabled::runtime::ios_for_sdk(paths, sdk_id)
}

#[derive(Clone, Debug)]
pub struct Product {
    pub app: PathBuf,
    pub bundle_id: String,
    pub name: String,
    pub input: String,
    pub project: PathBuf,
    pub scheme: Option<String>,
    pub target: String,
    pub configuration: String,
    pub sdk: String,
    pub seconds: f64,
    pub warnings: Vec<String>,
    pub derived_data: PathBuf,
}

impl Product {
    pub fn json(&self) -> Json {
        Json::obj()
            .set("app", self.app.display().to_string())
            .set("bundle_id", self.bundle_id.as_str())
            .set("name", self.name.as_str())
            .set("input", self.input.as_str())
            .set("project", self.project.display().to_string())
            .set("scheme", self.scheme.as_deref())
            .set("target", self.target.as_str())
            .set("configuration", self.configuration.as_str())
            .set("sdk", self.sdk.as_str())
            .set("platform", "iphonesimulator")
            .set("arch", ARCH)
            .set("seconds", (self.seconds * 100.0).round() / 100.0)
            .set("derived_data", self.derived_data.display().to_string())
            .set(
                "warnings",
                Json::Arr(
                    self.warnings
                        .iter()
                        .map(|w| Json::from(w.as_str()))
                        .collect(),
                ),
            )
    }
    pub fn summary(&self) -> String {
        let mut s = String::new();
        for w in &self.warnings {
            s.push_str(&format!("warning: {w}\n"));
        }
        s.push_str(&format!(
            "built {} ({}, {} {}) in {:.1}s\n  {}",
            self.bundle_id,
            self.target,
            self.configuration,
            ARCH,
            self.seconds,
            self.app.display()
        ));
        s
    }
}

pub struct Log {
    pub verbose: bool,
    pub quiet: bool,
}
impl Log {
    pub fn step(&self, msg: impl AsRef<str>) {
        if !self.quiet {
            eprintln!("{}", msg.as_ref());
        }
    }
}

fn fail(msg: impl Into<String>) -> ApiError {
    ApiError::new(422, "build_failed", msg)
}

// ------------------------------------------------------------------ listing

pub fn list(req: &Request) -> Result<Json, ApiError> {
    let input = detect::detect(&req.path)?;
    let mut out = Json::obj()
        .set("input", input.kind())
        .set("path", input.path().display().to_string());
    match &input {
        Input::Package(dir) => {
            out = out.set("package", dir.display().to_string());
        }
        _ => {
            let (projects, schemes) = load_xcode(&input)?;
            let mut targets = Vec::new();
            for p in &projects {
                for t in p.targets() {
                    targets.push(
                        Json::obj()
                            .set("name", t.name.as_str())
                            .set("project", p.name.as_str())
                            .set("product_type", t.product_type.as_str()),
                    );
                }
            }
            out = out
                .set(
                    "schemes",
                    Json::Arr(
                        schemes
                            .iter()
                            .map(|s| {
                                Json::obj()
                                    .set("name", s.name.as_str())
                                    .set("shared", s.shared)
                                    .set("launches", s.launch.as_ref().map(|l| l.2.as_str()))
                            })
                            .collect(),
                    ),
                )
                .set("targets", Json::Arr(targets))
                .set(
                    "configurations",
                    Json::Arr(
                        projects
                            .first()
                            .map(|p| p.configuration_names())
                            .unwrap_or_default()
                            .into_iter()
                            .map(Json::from)
                            .collect(),
                    ),
                );
        }
    }
    Ok(out)
}

pub fn list_text(j: &Json) -> String {
    let mut s = format!(
        "{} {}\n",
        j.str("input").unwrap_or(""),
        j.str("path").unwrap_or("")
    );
    if let Some(Json::Arr(schemes)) = j.get("schemes") {
        s.push_str("Schemes:\n");
        for sc in schemes {
            s.push_str(&format!(
                "  {}{}\n",
                sc.str("name").unwrap_or(""),
                sc.str("launches")
                    .map(|l| format!(" (runs {l})"))
                    .unwrap_or_default()
            ));
        }
    }
    if let Some(Json::Arr(targets)) = j.get("targets") {
        s.push_str("Targets:\n");
        for t in targets {
            s.push_str(&format!(
                "  {} [{}] in {}\n",
                t.str("name").unwrap_or(""),
                t.str("product_type")
                    .unwrap_or("")
                    .trim_start_matches("com.apple.product-type."),
                t.str("project").unwrap_or("")
            ));
        }
    }
    if let Some(Json::Arr(c)) = j.get("configurations") {
        s.push_str(&format!(
            "Configurations: {}\n",
            c.iter()
                .filter_map(|x| x.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    s.trim_end().to_string()
}

fn load_xcode(input: &Input) -> Result<(Vec<Project>, Vec<Scheme>), ApiError> {
    let mut projects = Vec::new();
    let mut schemes = Vec::new();
    match input {
        Input::Workspace(ws) => {
            let base = ws.parent().unwrap().to_path_buf();
            schemes.extend(xcode::schemes_in(ws, &base));
            for p in xcode::workspace_projects(ws)? {
                if !p.join("project.pbxproj").is_file() {
                    return Err(ApiError::invalid(format!(
                        "{} lists {}, which does not exist{}",
                        ws.display(),
                        p.display(),
                        if p.to_string_lossy().contains("Pods") {
                            " (run `pod install` first; CocoaPods is not run by sable build)"
                        } else {
                            ""
                        }
                    )));
                }
                let proj = Project::load(&p)?;
                for s in xcode::schemes_in(&p, p.parent().unwrap()) {
                    if !schemes.iter().any(|x: &Scheme| x.name == s.name) {
                        schemes.push(s);
                    }
                }
                projects.push(proj);
            }
        }
        Input::Project(p) => {
            let proj = Project::load(p)?;
            schemes.extend(xcode::schemes_in(p, p.parent().unwrap()));
            projects.push(proj);
        }
        Input::Package(_) => {}
    }
    if projects.is_empty() && !matches!(input, Input::Package(_)) {
        return Err(ApiError::invalid(format!(
            "{} references no projects",
            input.path().display()
        )));
    }
    Ok((projects, schemes))
}

// ------------------------------------------------------------------ entry

pub fn build(paths: &Paths, req: &Request) -> Result<Product, ApiError> {
    let start = Instant::now();
    let log = Log {
        verbose: req.verbose,
        quiet: req.quiet,
    };
    let input = detect::detect(&req.path)?;
    let sdk = sdk::resolve(paths, req.sdk.as_deref())?;
    let tc = Toolchain::find()?;
    let mut warnings = Vec::new();
    let (tc_minor, sdk_minor) = (tc.swift_minor(), toolchain::minor_of(&sdk.swift_version));
    if !sdk_minor.is_empty() && tc_minor != sdk_minor {
        let msg = format!(
            "Swift {} cannot read this SDK's Swift interfaces, which were written by {}; install Swift {sdk_minor}.x for Linux (swift.org)",
            tc.swift_version, sdk.swift_version
        );
        if std::env::var("SABLE_ALLOW_SWIFT_MISMATCH").as_deref() != Ok("1") {
            return Err(ApiError::new(412, "swift_version_mismatch", msg));
        }
        warnings.push(msg);
    }
    log.step(format!(
        "sable build: {} {} with {} and iPhoneSimulator {} ({})",
        input.kind(),
        input.path().display(),
        tc.swift_version,
        sdk.version,
        sdk.id
    ));
    // The SDK's Swift modules, compiled once per SDK and compiler.
    crate::prebuild::ensure(&sdk, &tc, &module_cache(paths, &sdk, &tc), &log)?;
    // Nothing changed since the last successful build: its product stands.
    let stamp = derived_dir(paths, req, input.path()).join("sable-up-to-date.json");
    let fingerprint = fingerprint(req, &input, &sdk, &tc);
    let unchanged = (!req.clean)
        .then(|| fsutil::read_text(&stamp).ok())
        .flatten()
        .and_then(|t| Json::parse(&t).ok())
        .filter(|j| j.str("fingerprint") == Some(fingerprint.as_str()))
        .and_then(|j| j.get("product").and_then(Product::from_json))
        .filter(|p| p.app.join("Info.plist").is_file());
    let mut product = match unchanged {
        Some(p) => {
            log.step(
                "up to date: no project, source or resource file changed since the last build",
            );
            p
        }
        None => {
            let mut p = match &input {
                Input::Package(dir) => spm::build_package_app(paths, req, &log, &sdk, &tc, dir)?,
                _ => build_xcode(paths, req, &log, &sdk, &tc, &input)?,
            };
            p.warnings.splice(0..0, warnings);
            let record = Json::obj()
                .set("fingerprint", fingerprint.as_str())
                .set("product", p.json());
            fsutil::write(&stamp, record.pretty() + "\n")?;
            p
        }
    };
    if let Some(out) = &req.output {
        let out = fsutil::absolute(out);
        fsutil::mkdirs(&out)?;
        let dest = out.join(fsutil::file_name(&product.app));
        fsutil::remove(&dest)?;
        fsutil::copy_tree(&product.app, &dest, &|_| false)?;
        product.app = dest;
    }
    product.seconds = start.elapsed().as_secs_f64();
    Ok(product)
}

/// Every file a build of `path` can depend on (path, size, modification
/// time), from the repository's top or the project's folder; build output,
/// VCS data and per-user Xcode state are left out. None past 50,000 files.
pub fn tree_snapshot(path: &Path) -> Option<String> {
    let start =
        if path.is_dir() && !matches!(fsutil::ext(path).as_str(), "xcodeproj" | "xcworkspace") {
            path.to_path_buf()
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or_default()
        };
    // The repository's top (local packages often sit beside the project), else the project's folder.
    let root = start
        .ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
        .unwrap_or(start);
    // Past this many files the walk costs more than it saves: always build.
    const LIMIT: usize = 50_000;
    fn walk(dir: &Path, out: &mut String, n: &mut usize) {
        if *n > LIMIT {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            if matches!(
                name.as_str(),
                ".git"
                    | ".svn"
                    | ".hg"
                    | "build"
                    | "DerivedData"
                    | ".build"
                    | "xcuserdata"
                    | ".swiftpm"
                    | ".DS_Store"
            ) || name.ends_with(".xcuserstate")
            {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            *n += 1;
            if m.is_dir() {
                walk(&e.path(), out, n);
            } else {
                out.push_str(&format!(
                    "{}|{}|{:?}\n",
                    e.path().display(),
                    m.len(),
                    m.modified().ok()
                ));
            }
        }
    }
    let mut text = String::new();
    let mut n = 0;
    walk(&root, &mut text, &mut n);
    (n <= LIMIT).then_some(text)
}

/// What a build depends on, hashed: every file under the project's root
/// (path, size, modification time; build output, VCS and per-user Xcode
/// state left out), local Swift packages, the SDK, the compiler, this sable,
/// and the request. Equal fingerprints mean the last product is current.
fn fingerprint(req: &Request, input: &Input, sdk: &Sdk, tc: &Toolchain) -> String {
    let path = input.path();
    let mut text = format!(
        "{}\n{:?} {:?} {:?} {:?} {:?} {}\n{} {}\n{} {:?}\n",
        path.display(),
        req.scheme,
        req.target,
        req.configuration,
        req.sdk,
        req.jobs,
        req.skip_scripts,
        sdk.id,
        tc.swift_version,
        sabled::store::VERSION,
        std::env::current_exe()
            .ok()
            .and_then(|e| std::fs::metadata(e).ok())
            .and_then(|m| m.modified().ok()),
    );
    match tree_snapshot(path) {
        Some(t) => text.push_str(&t),
        None => return format!("unbounded-{:?}", std::time::SystemTime::now()),
    }
    crate::sha::hex(&crate::sha::sha256(text.as_bytes()))
}

impl Product {
    /// The product recorded by `json()`.
    pub fn from_json(j: &Json) -> Option<Product> {
        Some(Product {
            app: PathBuf::from(j.str("app")?),
            bundle_id: j.str("bundle_id")?.to_string(),
            name: j.str("name")?.to_string(),
            input: j.str("input").unwrap_or("").to_string(),
            project: PathBuf::from(j.str("project").unwrap_or("")),
            scheme: j.str("scheme").map(str::to_string),
            target: j.str("target").unwrap_or("").to_string(),
            configuration: j.str("configuration").unwrap_or("").to_string(),
            sdk: j.str("sdk").unwrap_or("").to_string(),
            seconds: 0.0,
            warnings: j
                .get("warnings")
                .map(|w| {
                    w.as_array()
                        .iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            derived_data: PathBuf::from(j.str("derived_data").unwrap_or("")),
        })
    }
}

/// Build a project sable build generated itself (SwiftPM apps, source folders).
pub fn build_generated(
    paths: &Paths,
    req: &Request,
    log: &Log,
    sdk: &Sdk,
    tc: &Toolchain,
    project: &Path,
) -> Result<Product, ApiError> {
    build_xcode(
        paths,
        req,
        log,
        sdk,
        tc,
        &Input::Project(project.to_path_buf()),
    )
}

pub fn derived_dir(paths: &Paths, req: &Request, project: &Path) -> PathBuf {
    if let Some(d) = &req.derived_data {
        return fsutil::absolute(d);
    }
    let key = crate::sha::hex(&crate::sha::sha256(
        project.display().to_string().as_bytes(),
    ));
    paths
        .home
        .join("build")
        .join(format!("{}-{}", fsutil::stem(project), &key[..12]))
}

pub fn module_cache(paths: &Paths, sdk: &Sdk, tc: &Toolchain) -> PathBuf {
    let key = crate::sha::hex(&crate::sha::sha256(
        format!("{}{}", sdk.id, tc.swift_version).as_bytes(),
    ));
    paths
        .home
        .join("build")
        .join(format!("ModuleCache-{}-{}", sdk.id, &key[..8]))
}

// ------------------------------------------------------------------ xcode

/// The chosen scheme name, the targets it builds, the one it launches, and its configuration.
type Choice = (Option<String>, Vec<NodeRef>, NodeRef, Option<String>);

struct Graph<'a> {
    projects: &'a [Project],
}

#[derive(Clone)]
struct NodeRef {
    proj: usize,
    target: Target,
}

impl Graph<'_> {
    fn find_id(&self, id: &str) -> Option<NodeRef> {
        for (i, p) in self.projects.iter().enumerate() {
            if let Some(t) = p.target(id) {
                return Some(NodeRef { proj: i, target: t });
            }
        }
        None
    }
    fn find_container(&self, container: &Path, id: &str, name: &str) -> Option<NodeRef> {
        for (i, p) in self.projects.iter().enumerate() {
            if fsutil::normalize(&p.path) == fsutil::normalize(container)
                && let Some(t) = p.target(id).or_else(|| p.target_named(name))
            {
                return Some(NodeRef { proj: i, target: t });
            }
        }
        self.find_id(id)
    }
    fn find_product(&self, product_file: &str) -> Option<NodeRef> {
        for (i, p) in self.projects.iter().enumerate() {
            for t in p.targets() {
                let names = [
                    format!("{}.framework", t.product_name),
                    format!("lib{}.a", t.product_name),
                    format!("{}.appex", t.product_name),
                    format!("{}.framework", t.name),
                    format!("lib{}.a", t.name),
                    format!("{}.appex", t.name),
                ];
                if names.iter().any(|n| n == product_file) {
                    return Some(NodeRef { proj: i, target: t });
                }
            }
        }
        None
    }
    /// Direct dependencies: explicit target dependencies plus targets whose
    /// products the target links or embeds.
    fn deps(&self, n: &NodeRef) -> Vec<NodeRef> {
        let p = &self.projects[n.proj];
        let mut out: Vec<NodeRef> = Vec::new();
        for d in &n.target.dependencies {
            let found = if let Some(rest) = d.strip_prefix("proxy:") {
                let id = rest.rsplit(':').next().unwrap_or("");
                self.find_id(id)
            } else {
                p.target(d).map(|t| NodeRef {
                    proj: n.proj,
                    target: t,
                })
            };
            if let Some(f) = found {
                out.push(f);
            }
        }
        for ph in p.phases(&n.target) {
            let files: Vec<FileItem> = match ph {
                Phase::Frameworks(f) => f,
                Phase::CopyFiles { files, .. } => files,
                _ => continue,
            };
            for f in files.iter().filter(|f| f.built_product) {
                if let Some(t) = self.find_product(&fsutil::file_name(&f.path)) {
                    out.push(t);
                }
            }
        }
        let mut seen = BTreeSet::new();
        out.retain(|r| seen.insert((r.proj, r.target.id.clone())));
        out
    }
}

/// Pick the scheme/target to build: --target, --scheme, the only runnable
/// scheme, or the only application target.
fn choose(req: &Request, projects: &[Project], schemes: &[Scheme]) -> Result<Choice, ApiError> {
    let g = Graph { projects };
    if let Some(t) = &req.target {
        for (i, p) in projects.iter().enumerate() {
            if let Some(target) = p.target_named(t) {
                let n = NodeRef { proj: i, target };
                return Ok((None, vec![n.clone()], n, None));
            }
        }
        return Err(ApiError::not_found(format!(
            "no target named {t} (see `sable build --list`)"
        )));
    }
    let resolve_scheme = |s: &Scheme| -> Option<(Vec<NodeRef>, NodeRef)> {
        let mut roots: Vec<NodeRef> = s
            .build
            .iter()
            .filter_map(|(c, id, name)| g.find_container(c, id, name))
            .collect();
        let launch = s
            .launch
            .as_ref()
            .and_then(|(c, id, name)| g.find_container(c, id, name))
            .or_else(|| {
                roots
                    .iter()
                    .find(|r| xcode::is_app(&r.target.product_type))
                    .cloned()
            })?;
        if !xcode::is_app(&launch.target.product_type) {
            return None;
        }
        roots.retain(|r| {
            !r.target.product_type.contains("bundle.unit-test")
                && !r.target.product_type.contains("bundle.ui-testing")
        });
        Some((roots, launch))
    };
    if let Some(name) = &req.scheme {
        if !schemes.iter().any(|s| &s.name == name) {
            // Xcode autocreates a scheme per target when a project has none shared.
            for (i, p) in projects.iter().enumerate() {
                if let Some(target) = p.target_named(name)
                    && xcode::is_app(&target.product_type)
                {
                    let n = NodeRef { proj: i, target };
                    return Ok((Some(name.clone()), vec![n.clone()], n, None));
                }
            }
        }
        let s = schemes.iter().find(|s| &s.name == name).ok_or_else(|| {
            ApiError::not_found(format!(
                "no scheme named {name}; schemes: {}",
                schemes
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        let (roots, launch) = resolve_scheme(s).ok_or_else(|| {
            ApiError::invalid(format!(
                "scheme {name} does not run an iOS application target"
            ))
        })?;
        return Ok((
            Some(s.name.clone()),
            roots,
            launch,
            s.launch_configuration.clone(),
        ));
    }
    let runnable: Vec<(&Scheme, (Vec<NodeRef>, NodeRef))> = schemes
        .iter()
        .filter_map(|s| resolve_scheme(s).map(|r| (s, r)))
        .collect();
    let apps: Vec<NodeRef> = projects
        .iter()
        .enumerate()
        .flat_map(|(i, p)| {
            p.targets()
                .into_iter()
                .filter(|t| xcode::is_app(&t.product_type))
                .map(move |t| NodeRef { proj: i, target: t })
        })
        .collect();
    if runnable.len() == 1 {
        let (s, (roots, launch)) = runnable.into_iter().next().unwrap();
        return Ok((
            Some(s.name.clone()),
            roots,
            launch,
            s.launch_configuration.clone(),
        ));
    }
    if runnable.len() > 1 {
        // Prefer the scheme named after the project's only app target.
        if apps.len() == 1
            && let Some((s, (roots, launch))) =
                runnable.iter().find(|(s, _)| s.name == apps[0].target.name)
        {
            return Ok((
                Some(s.name.clone()),
                roots.clone(),
                launch.clone(),
                s.launch_configuration.clone(),
            ));
        }
        return Err(ApiError::invalid(format!(
            "several schemes run apps ({}); pass --scheme NAME",
            runnable
                .iter()
                .map(|(s, _)| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    match apps.len() {
        1 => {
            let n = apps.into_iter().next().unwrap();
            Ok((None, vec![n.clone()], n, None))
        }
        0 => Err(ApiError::invalid(
            "the project has no iOS application target",
        )),
        _ => Err(ApiError::invalid(format!(
            "several application targets ({}); pass --scheme or --target",
            apps.iter()
                .map(|a| a.target.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Topological order (dependencies first) of everything reachable from roots.
fn order(g: &Graph, roots: &[NodeRef]) -> Result<Vec<NodeRef>, ApiError> {
    let mut out: Vec<NodeRef> = Vec::new();
    let mut state: BTreeMap<(usize, String), u8> = BTreeMap::new();
    fn visit(
        g: &Graph,
        n: &NodeRef,
        state: &mut BTreeMap<(usize, String), u8>,
        out: &mut Vec<NodeRef>,
    ) -> Result<(), ApiError> {
        let key = (n.proj, n.target.id.clone());
        match state.get(&key) {
            Some(2) => return Ok(()),
            Some(1) => {
                return Err(ApiError::invalid(format!(
                    "dependency cycle through target {}",
                    n.target.name
                )));
            }
            _ => {}
        }
        state.insert(key.clone(), 1);
        for d in g.deps(n) {
            visit(g, &d, state, out)?;
        }
        state.insert(key, 2);
        out.push(n.clone());
        Ok(())
    }
    for r in roots {
        visit(g, r, &mut state, &mut out)?;
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    App,
    AppExtension,
    Framework,
    StaticLib,
    DynamicLib,
    Bundle,
    Unsupported(String),
}

pub fn kind_of(product_type: &str) -> Kind {
    match product_type {
        t if xcode::is_app(t) => Kind::App,
        "com.apple.product-type.app-extension"
        | "com.apple.product-type.extensionkit-extension" => Kind::AppExtension,
        "com.apple.product-type.framework" => Kind::Framework,
        "com.apple.product-type.library.static" => Kind::StaticLib,
        "com.apple.product-type.library.dynamic" => Kind::DynamicLib,
        "com.apple.product-type.bundle" => Kind::Bundle,
        other => Kind::Unsupported(other.to_string()),
    }
}

/// Xcode's defaults for the settings this build reads.
pub fn defaults(
    target: &Target,
    project: &Project,
    config: &str,
    derived: &Path,
    sdk: &Sdk,
    tc: &Toolchain,
) -> Level {
    let mut l = Level::new();
    let products = derived.join(format!("Build/Products/{config}-iphonesimulator"));
    let objroot = derived.join("Build/Intermediates.noindex");
    let temp = objroot.join(format!(
        "{}.build/{config}-iphonesimulator/{}.build",
        project.name, target.name
    ));
    let kind = kind_of(&target.product_type);
    let (wrapper_ext, package_type) = match kind {
        Kind::App => ("app", "APPL"),
        Kind::AppExtension => ("appex", "XPC!"),
        Kind::Framework => ("framework", "FMWK"),
        Kind::Bundle => ("bundle", "BNDL"),
        _ => ("", ""),
    };
    let toolchain_dir = tc
        .swiftc
        .parent()
        .and_then(Path::parent)
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let pairs: Vec<(&str, String)> = vec![
        ("TARGET_NAME", target.name.clone()),
        ("TARGETNAME", target.name.clone()),
        ("PROJECT_NAME", project.name.clone()),
        ("PROJECT", project.name.clone()),
        ("PROJECT_DIR", project.dir.display().to_string()),
        ("SRCROOT", project.dir.display().to_string()),
        ("SOURCE_ROOT", project.dir.display().to_string()),
        ("PROJECT_FILE_PATH", project.path.display().to_string()),
        ("CONFIGURATION", config.to_string()),
        ("PLATFORM_NAME", "iphonesimulator".into()),
        ("EFFECTIVE_PLATFORM_NAME", "-iphonesimulator".into()),
        ("PLATFORM_DISPLAY_NAME", "iOS Simulator".into()),
        ("PLATFORM_FAMILY_NAME", "iOS".into()),
        ("SDK_NAME", format!("iphonesimulator{}", sdk.version)),
        ("SDK_VERSION", sdk.version.clone()),
        ("SDKROOT", sdk.sdk.display().to_string()),
        ("SDK_DIR", sdk.sdk.display().to_string()),
        ("SUPPORTED_PLATFORMS", "iphonesimulator iphoneos".into()),
        ("ARCHS", ARCH.into()),
        ("CURRENT_ARCH", ARCH.into()),
        ("NATIVE_ARCH", ARCH.into()),
        ("VALID_ARCHS", "arm64 x86_64".into()),
        ("CURRENT_VARIANT", "normal".into()),
        ("DEVELOPER_DIR", "/sable/no-xcode".into()),
        ("TOOLCHAIN_DIR", toolchain_dir),
        (
            "BUILD_DIR",
            derived.join("Build/Products").display().to_string(),
        ),
        (
            "BUILD_ROOT",
            derived.join("Build/Products").display().to_string(),
        ),
        (
            "SYMROOT",
            derived.join("Build/Products").display().to_string(),
        ),
        ("OBJROOT", objroot.display().to_string()),
        (
            "PROJECT_TEMP_ROOT",
            objroot
                .join(format!("{}.build", project.name))
                .display()
                .to_string(),
        ),
        ("CONFIGURATION_BUILD_DIR", products.display().to_string()),
        ("BUILT_PRODUCTS_DIR", products.display().to_string()),
        ("TARGET_BUILD_DIR", products.display().to_string()),
        (
            "CONFIGURATION_TEMP_DIR",
            objroot
                .join(format!("{}.build/{config}-iphonesimulator", project.name))
                .display()
                .to_string(),
        ),
        ("TARGET_TEMP_DIR", temp.display().to_string()),
        ("TEMP_DIR", temp.display().to_string()),
        (
            "DERIVED_FILE_DIR",
            temp.join("DerivedSources").display().to_string(),
        ),
        (
            "DERIVED_FILES_DIR",
            temp.join("DerivedSources").display().to_string(),
        ),
        (
            "DERIVED_SOURCES_DIR",
            temp.join("DerivedSources").display().to_string(),
        ),
        (
            "OBJECT_FILE_DIR_normal",
            temp.join("Objects-normal").display().to_string(),
        ),
        ("PRODUCT_NAME", "$(TARGET_NAME)".into()),
        (
            "PRODUCT_MODULE_NAME",
            "$(PRODUCT_NAME:c99extidentifier)".into(),
        ),
        (
            "EXECUTABLE_NAME",
            "$(EXECUTABLE_PREFIX)$(PRODUCT_NAME)$(EXECUTABLE_SUFFIX)".into(),
        ),
        (
            "EXECUTABLE_PREFIX",
            if kind == Kind::StaticLib {
                "lib".into()
            } else {
                String::new()
            },
        ),
        (
            "EXECUTABLE_SUFFIX",
            if kind == Kind::StaticLib {
                ".a".into()
            } else {
                String::new()
            },
        ),
        ("WRAPPER_EXTENSION", wrapper_ext.into()),
        (
            "WRAPPER_SUFFIX",
            if wrapper_ext.is_empty() {
                String::new()
            } else {
                format!(".{wrapper_ext}")
            },
        ),
        ("WRAPPER_NAME", "$(PRODUCT_NAME)$(WRAPPER_SUFFIX)".into()),
        (
            "FULL_PRODUCT_NAME",
            if wrapper_ext.is_empty() {
                "$(EXECUTABLE_NAME)".into()
            } else {
                "$(WRAPPER_NAME)".into()
            },
        ),
        ("CONTENTS_FOLDER_PATH", "$(WRAPPER_NAME)".into()),
        ("EXECUTABLE_FOLDER_PATH", "$(WRAPPER_NAME)".into()),
        (
            "EXECUTABLE_PATH",
            "$(EXECUTABLE_FOLDER_PATH)/$(EXECUTABLE_NAME)".into(),
        ),
        (
            "UNLOCALIZED_RESOURCES_FOLDER_PATH",
            "$(WRAPPER_NAME)".into(),
        ),
        (
            "FRAMEWORKS_FOLDER_PATH",
            "$(WRAPPER_NAME)/Frameworks".into(),
        ),
        ("PLUGINS_FOLDER_PATH", "$(WRAPPER_NAME)/PlugIns".into()),
        ("INFOPLIST_PATH", "$(WRAPPER_NAME)/Info.plist".into()),
        ("PRODUCT_TYPE", target.product_type.clone()),
        ("PRODUCT_BUNDLE_PACKAGE_TYPE", package_type.into()),
        ("IPHONEOS_DEPLOYMENT_TARGET", sdk.version.clone()),
        ("TARGETED_DEVICE_FAMILY", "1".into()),
        ("SWIFT_OPTIMIZATION_LEVEL", "-O".into()),
        ("SWIFT_COMPILATION_MODE", "singlefile".into()),
        ("GCC_OPTIMIZATION_LEVEL", "s".into()),
        ("DEVELOPMENT_LANGUAGE", "en".into()),
        ("CLANG_ENABLE_MODULES", "NO".into()),
        ("DEAD_CODE_STRIPPING", "YES".into()),
        ("DEFINES_MODULE", "NO".into()),
        ("ENABLE_BITCODE", "NO".into()),
        (
            "MACH_O_TYPE",
            match kind {
                Kind::App | Kind::AppExtension => "mh_execute",
                Kind::Framework | Kind::DynamicLib => "mh_dylib",
                Kind::StaticLib => "staticlib",
                Kind::Bundle => "mh_bundle",
                _ => "mh_execute",
            }
            .into(),
        ),
        ("DYLIB_INSTALL_NAME_BASE", "@rpath".into()),
        (
            "LD_DYLIB_INSTALL_NAME",
            "$(DYLIB_INSTALL_NAME_BASE:standardizepath)/$(EXECUTABLE_PATH)".into(),
        ),
        (
            "USER",
            std::env::var("USER").unwrap_or_else(|_| "sable".into()),
        ),
        (
            "HOME",
            std::env::var("HOME").unwrap_or_else(|_| "/root".into()),
        ),
        ("SWIFT_PLATFORM_TARGET_PREFIX", "ios".into()),
        ("LLVM_TARGET_TRIPLE_SUFFIX", "-simulator".into()),
        ("ACTION", "build".into()),
        ("SCRIPT_INPUT_FILE_COUNT", "0".into()),
        ("SCRIPT_OUTPUT_FILE_COUNT", "0".into()),
    ];
    for (k, v) in pairs {
        l.set(k, v);
    }
    l
}

struct Ctx<'a> {
    req: &'a Request,
    log: &'a Log,
    sdk: &'a Sdk,
    tc: &'a Toolchain,
    derived: PathBuf,
    module_cache: PathBuf,
    config: String,
    jobs: usize,
    packages: spm::Outputs,
    warnings: Vec<String>,
}

/// What a built target offers its dependents.
#[derive(Clone, Debug, Default)]
struct Built {
    kind: Option<Kind>,
    /// Objects of static libraries, linked directly into dependents.
    objects: Vec<PathBuf>,
    /// Bundles to embed (frameworks, extensions) and where.
    product: Option<PathBuf>,
    /// Swift package products this target pulls in (static libs pass them up).
    package_products: Vec<String>,
}

fn build_xcode(
    paths: &Paths,
    req: &Request,
    log: &Log,
    sdk: &Sdk,
    tc: &Toolchain,
    input: &Input,
) -> Result<Product, ApiError> {
    let (projects, schemes) = load_xcode(input)?;
    let (scheme, roots, launch, scheme_config) = choose(req, &projects, &schemes)?;
    let g = Graph {
        projects: &projects,
    };
    let config = req
        .configuration
        .clone()
        .or(scheme_config)
        .unwrap_or_else(|| {
            let names = projects[launch.proj].configuration_names();
            if names.iter().any(|n| n == "Debug") {
                "Debug".into()
            } else {
                projects[launch.proj].default_configuration()
            }
        });
    if !projects[launch.proj]
        .configuration_names()
        .contains(&config)
    {
        return Err(ApiError::invalid(format!(
            "no configuration {config}; the project has {}",
            projects[launch.proj].configuration_names().join(", ")
        )));
    }
    let mut roots = roots;
    if !roots.iter().any(|r| r.target.id == launch.target.id) {
        roots.push(launch.clone());
    }
    let nodes = order(&g, &roots)?;
    let derived = derived_dir(paths, req, input.path());
    if req.clean {
        fsutil::remove(&derived.join("Build"))?;
        // As Xcode's clean: Swift packages are rebuilt, their checkouts kept.
        spm::clean(&derived)?;
    }
    log.step(format!(
        "scheme {} → target {} ({config}); {} target(s) to build",
        scheme.as_deref().unwrap_or("(none)"),
        launch.target.name,
        nodes.len()
    ));
    // Swift packages used anywhere in the graph, built once.
    let mut wanted: Vec<(usize, xcode::PackageProduct)> = Vec::new();
    for n in &nodes {
        for pp in &n.target.package_products {
            wanted.push((n.proj, pp.clone()));
        }
    }
    let jobs = req.jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    });
    let module_cache = module_cache(paths, sdk, tc);
    let packages = if wanted.is_empty() {
        spm::Outputs::default()
    } else {
        log.step(format!(
            "resolving and building {} Swift package product(s)",
            wanted.len()
        ));
        spm::build_for_xcode(
            &spm::Env {
                sdk,
                tc,
                log,
                derived: &derived,
                config: &config,
                jobs,
                module_cache: &module_cache,
                deployment_target: &deployment_target_of(
                    &projects[launch.proj],
                    &launch.target,
                    &config,
                    &derived,
                    sdk,
                    tc,
                )?,
            },
            &projects,
            input,
            &wanted,
        )?
    };
    let mut ctx = Ctx {
        req,
        log,
        sdk,
        tc,
        derived: derived.clone(),
        module_cache,
        config: config.clone(),
        jobs,
        packages,
        warnings: Vec::new(),
    };
    let mut built: BTreeMap<(usize, String), Built> = BTreeMap::new();
    let mut app_out: Option<(PathBuf, String)> = None;
    for n in &nodes {
        let deps: Vec<Built> = g
            .deps(n)
            .iter()
            .filter_map(|d| built.get(&(d.proj, d.target.id.clone())).cloned())
            .collect();
        let is_launch = n.target.id == launch.target.id && n.proj == launch.proj;
        let b = match build_target(&mut ctx, &projects[n.proj], &n.target, &deps) {
            Ok(b) => b,
            // An app extension that cannot be built (e.g. it needs code from an
            // Intent definition) does not stop the app: it is left out, loudly.
            Err(e) if !is_launch && kind_of(&n.target.product_type) == Kind::AppExtension => {
                let first = e
                    .message
                    .lines()
                    .find(|l| l.contains("error:"))
                    .unwrap_or_else(|| e.message.lines().next().unwrap_or(""))
                    .trim()
                    .to_string();
                ctx.warnings.push(format!(
                    "app extension {} was NOT built and is not embedded: {first}",
                    n.target.name
                ));
                Built::default()
            }
            Err(e) => return Err(e),
        };
        if n.target.id == launch.target.id
            && n.proj == launch.proj
            && let Some(p) = &b.product
        {
            let info = Plist::parse(&fsutil::read(&p.join("Info.plist"))?).map_err(fail)?;
            app_out = Some((
                p.clone(),
                info.str("CFBundleIdentifier").unwrap_or("").to_string(),
            ));
        }
        built.insert((n.proj, n.target.id.clone()), b);
    }
    let (app, bundle_id) =
        app_out.ok_or_else(|| fail("the application target produced no bundle"))?;
    let mut warnings = std::mem::take(&mut ctx.packages.warnings);
    warnings.extend(ctx.warnings);
    // One line per distinct warning; no "missing embed" noise for extensions
    // already reported as not built.
    let skipped: Vec<String> = warnings
        .iter()
        .filter_map(|w| {
            w.strip_prefix("app extension ")
                .and_then(|r| r.split(' ').next())
                .map(|n| format!("{n}.appex"))
        })
        .collect();
    let mut seen = BTreeSet::new();
    warnings.retain(|w| {
        !(w.ends_with("to embed does not exist") && skipped.iter().any(|s| w.contains(s.as_str())))
            && seen.insert(w.clone())
    });
    Ok(Product {
        name: fsutil::stem(&app),
        app,
        bundle_id,
        input: input.kind().into(),
        project: input.path().to_path_buf(),
        scheme,
        target: launch.target.name.clone(),
        configuration: config,
        sdk: sdk.id.clone(),
        seconds: 0.0,
        warnings,
        derived_data: derived,
    })
}

fn deployment_target_of(
    p: &Project,
    t: &Target,
    config: &str,
    derived: &Path,
    sdk: &Sdk,
    tc: &Toolchain,
) -> Result<String, ApiError> {
    let s = target_settings(p, t, config, derived, sdk, tc)?;
    Ok(s.get("IPHONEOS_DEPLOYMENT_TARGET"))
}

fn target_settings(
    p: &Project,
    t: &Target,
    config: &str,
    derived: &Path,
    sdk: &Sdk,
    tc: &Toolchain,
) -> Result<Settings, ApiError> {
    let mut levels = vec![defaults(t, p, config, derived, sdk, tc)];
    levels.extend(p.levels(t, config)?);
    let mut s = Settings::new(
        levels,
        &format!("iphonesimulator{}", sdk.version),
        ARCH,
        config,
    );
    // SDKROOT in projects says "iphoneos"; this build is for the simulator SDK.
    let mut over = Level::new();
    over.set("SDKROOT", sdk.sdk.display().to_string());
    over.set("PLATFORM_NAME", "iphonesimulator");
    over.set("EFFECTIVE_PLATFORM_NAME", "-iphonesimulator");
    over.set("ARCHS", ARCH);
    over.set("CURRENT_ARCH", ARCH);
    s.push(over);
    Ok(s)
}

/// Map SWIFT_UPCOMING_FEATURE_* and friends to swiftc flags, as Xcode does.
fn swift_feature_flags(s: &Settings) -> Vec<String> {
    let mut f = Vec::new();
    let upcoming: &[(&str, &str)] = &[
        (
            "SWIFT_UPCOMING_FEATURE_CONCISE_MAGIC_FILE",
            "ConciseMagicFile",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_FORWARD_TRAILING_CLOSURES",
            "ForwardTrailingClosures",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_BARE_SLASH_REGEX_LITERALS",
            "BareSlashRegexLiterals",
        ),
        ("SWIFT_UPCOMING_FEATURE_EXISTENTIAL_ANY", "ExistentialAny"),
        (
            "SWIFT_UPCOMING_FEATURE_IMPLICIT_OPEN_EXISTENTIALS",
            "ImplicitOpenExistentials",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_IMPORT_OBJC_FORWARD_DECLS",
            "ImportObjcForwardDeclarations",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_DISABLE_OUTWARD_ACTOR_ISOLATION",
            "DisableOutwardActorInference",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_DEPRECATE_APPLICATION_MAIN",
            "DeprecateApplicationMain",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_ISOLATED_DEFAULT_VALUES",
            "IsolatedDefaultValues",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_GLOBAL_CONCURRENCY",
            "GlobalConcurrency",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_INFER_SENDABLE_FROM_CAPTURES",
            "InferSendableFromCaptures",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_GLOBAL_ACTOR_ISOLATED_TYPES_USABILITY",
            "GlobalActorIsolatedTypesUsability",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_REGION_BASED_ISOLATION",
            "RegionBasedIsolation",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_DYNAMIC_ACTOR_ISOLATION",
            "DynamicActorIsolation",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_NONFROZEN_ENUM_EXHAUSTIVITY",
            "NonfrozenEnumExhaustivity",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_INTERNAL_IMPORTS_BY_DEFAULT",
            "InternalImportsByDefault",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_MEMBER_IMPORT_VISIBILITY",
            "MemberImportVisibility",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_INFER_ISOLATED_CONFORMANCES",
            "InferIsolatedConformances",
        ),
        (
            "SWIFT_UPCOMING_FEATURE_NONISOLATED_NONSENDING_BY_DEFAULT",
            "NonisolatedNonsendingByDefault",
        ),
    ];
    let swift6 = s.get("SWIFT_VERSION").starts_with('6');
    let mut enabled: Vec<&str> = Vec::new();
    if s.bool("SWIFT_APPROACHABLE_CONCURRENCY") && !swift6 {
        enabled.extend([
            "DisableOutwardActorInference",
            "InferSendableFromCaptures",
            "GlobalActorIsolatedTypesUsability",
        ]);
    }
    for (k, feat) in upcoming {
        if s.bool(k) && !enabled.contains(feat) {
            enabled.push(feat);
        }
    }
    if s.bool("SWIFT_APPROACHABLE_CONCURRENCY") {
        for feat in [
            "InferIsolatedConformances",
            "NonisolatedNonsendingByDefault",
        ] {
            if !enabled.contains(&feat) {
                enabled.push(feat);
            }
        }
    }
    if s.get("SWIFT_DEFAULT_ACTOR_ISOLATION") == "MainActor" {
        f.push("-default-isolation=MainActor".into());
    }
    if (!s.get("SWIFT_VERSION").starts_with('6') || s.bool("SWIFT_ENABLE_BARE_SLASH_REGEX"))
        && (s.bool("SWIFT_ENABLE_BARE_SLASH_REGEX")
            || s.get_opt("SWIFT_ENABLE_BARE_SLASH_REGEX").is_none())
    {
        f.push("-enable-bare-slash-regex".into());
    }
    for feat in enabled {
        f.push("-enable-upcoming-feature".into());
        f.push(feat.into());
    }
    match s.get("SWIFT_STRICT_CONCURRENCY").as_str() {
        "complete" => f.push("-strict-concurrency=complete".into()),
        "targeted" => f.push("-strict-concurrency=targeted".into()),
        _ => {}
    }
    f
}

fn swift_version_flag(v: &str) -> String {
    let v = v.trim();
    if v.is_empty() {
        return "5".into();
    }
    let major = v.split('.').next().unwrap_or("5");
    match major {
        "4" if v.starts_with("4.2") => "4.2".into(),
        "4" => "4".into(),
        m => m.to_string(),
    }
}

fn expand_list(s: &Settings, key: &str) -> Vec<String> {
    s.list(key)
        .into_iter()
        .filter(|x| !x.is_empty() && x != "$(inherited)")
        .collect()
}

/// Search path settings; Xcode's trailing `/**` means recursive.
fn search_paths(s: &Settings, key: &str, base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in expand_list(s, key) {
        let (p, recursive) = match p.strip_suffix("/**") {
            Some(x) => (x.to_string(), true),
            None => (p, false),
        };
        let path = if Path::new(&p).is_absolute() {
            PathBuf::from(&p)
        } else {
            base.join(&p)
        };
        if recursive {
            let mut stack = vec![path.clone()];
            while let Some(d) = stack.pop() {
                if d.is_dir() {
                    out.push(d.clone());
                    if let Ok(e) = std::fs::read_dir(&d) {
                        for x in e.flatten() {
                            if x.file_type().is_ok_and(|t| t.is_dir())
                                && !xcode::BUNDLE_DIRS.contains(&fsutil::ext(&x.path()).as_str())
                            {
                                stack.push(x.path());
                            }
                        }
                    }
                }
            }
        } else {
            out.push(path);
        }
    }
    out
}

fn build_target(
    ctx: &mut Ctx,
    project: &Project,
    target: &Target,
    deps: &[Built],
) -> Result<Built, ApiError> {
    let kind = kind_of(&target.product_type);
    if let Kind::Unsupported(t) = &kind {
        if t.contains("test") {
            return Ok(Built::default());
        }
        ctx.warnings.push(format!(
            "target {} has product type {t}, which sable build does not build; skipped",
            target.name
        ));
        return Ok(Built::default());
    }
    if target.legacy {
        ctx.warnings.push(format!(
            "target {} is an aggregate/legacy target; only its scripts run",
            target.name
        ));
    }
    let s = target_settings(project, target, &ctx.config, &ctx.derived, ctx.sdk, ctx.tc)?;
    let products = PathBuf::from(s.get("BUILT_PRODUCTS_DIR"));
    let temp = PathBuf::from(s.get("TARGET_TEMP_DIR"));
    let objdir = temp.join(format!("Objects-normal/{ARCH}"));
    let derived_src = PathBuf::from(s.get("DERIVED_FILE_DIR"));
    fsutil::mkdirs(&objdir)?;
    fsutil::mkdirs(&derived_src)?;
    fsutil::mkdirs(&products)?;
    let module = s.get("PRODUCT_MODULE_NAME");
    let dt = s.get("IPHONEOS_DEPLOYMENT_TARGET");
    let triple = format!("{ARCH}-apple-ios{dt}-simulator");
    ctx.log.step(format!(
        "▸ {} ({})",
        target.name,
        target
            .product_type
            .trim_start_matches("com.apple.product-type.")
    ));

    let info_plist_file = s
        .get_opt("INFOPLIST_FILE")
        .filter(|v| !v.is_empty())
        .map(|v| {
            let p = PathBuf::from(&v);
            if p.is_absolute() {
                p
            } else {
                project.dir.join(p)
            }
        });

    // Gather phases (explicit + synchronized folders).
    let phases = project.phases(target);
    let sync = project.synchronized_files(target, info_plist_file.as_deref());
    let mut sources: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut resources: Vec<FileItem> = Vec::new();
    let mut frameworks: Vec<FileItem> = Vec::new();
    let mut copies: Vec<(u32, String, Vec<FileItem>)> = Vec::new();
    let mut scripts_before: Vec<Phase> = Vec::new();
    let mut scripts_after: Vec<Phase> = Vec::new();
    let mut seen_sources = false;
    for ph in &phases {
        match ph {
            Phase::Sources(f) => {
                seen_sources = true;
                sources.extend(f.iter().map(|i| (i.path.clone(), i.compiler_flags.clone())));
            }
            Phase::Resources(f) => resources.extend(f.iter().cloned()),
            Phase::Frameworks(f) => frameworks.extend(f.iter().cloned()),
            Phase::CopyFiles {
                dst_subfolder,
                dst_path,
                files,
                ..
            } => copies.push((*dst_subfolder, dst_path.clone(), files.clone())),
            Phase::Script { .. } => {
                if seen_sources {
                    scripts_after.push(ph.clone());
                } else {
                    scripts_before.push(ph.clone());
                }
            }
            Phase::Headers(_) => {}
        }
    }
    sources.extend(sync.sources.iter().map(|p| (p.clone(), None)));
    resources.extend(sync.resources.iter().cloned());
    for f in &sync.frameworks {
        frameworks.push(FileItem {
            path: f.clone(),
            region: None,
            file_type: String::new(),
            package_product: None,
            attributes: Vec::new(),
            compiler_flags: None,
            built_product: false,
            sdk_relative: false,
        });
    }
    let mut seen = BTreeSet::new();
    sources.retain(|(p, _)| seen.insert(p.clone()));
    let missing: Vec<String> = sources
        .iter()
        .filter(|(p, _)| !p.exists() && !p.starts_with(&derived_src))
        .map(|(p, _)| p.display().to_string())
        .collect();
    if !missing.is_empty() {
        return Err(fail(format!(
            "target {}: {} source file(s) listed in the project do not exist: {}{}",
            target.name,
            missing.len(),
            missing.join(", "),
            if missing.iter().any(|m| m.to_lowercase().contains("secret")) {
                " (projects often keep secrets out of git; look for a template next to it)"
            } else {
                ""
            }
        )));
    }

    if !ctx.req.skip_scripts {
        for sc in &scripts_before {
            run_script(ctx, &s, sc)?;
        }
    }

    // Core Data models (in Sources phases or synchronized folders): generated
    // entity classes join the sources, and the model compiles as a resource.
    let models: Vec<PathBuf> = sources
        .iter()
        .map(|(p, _)| p.clone())
        .chain(resources.iter().map(|r| r.path.clone()))
        .filter(|p| matches!(fsutil::ext(p).as_str(), "xcdatamodeld" | "xcdatamodel"))
        .collect();
    for m in &models {
        let out = derived_src.join("CoreDataGenerated").join(fsutil::stem(m));
        for f in crate::coredata::generate(m, &out)? {
            sources.push((f, None));
        }
        if !resources.iter().any(|r| &r.path == m) {
            resources.push(FileItem {
                path: m.clone(),
                region: None,
                file_type: String::new(),
                package_product: None,
                attributes: Vec::new(),
                compiler_flags: None,
                built_product: false,
                sdk_relative: false,
            });
        }
    }
    sources.retain(|(p, _)| !matches!(fsutil::ext(p).as_str(), "xcdatamodeld" | "xcdatamodel"));

    // Swift asset symbols from this target's catalogs.
    let catalogs: Vec<PathBuf> = resources
        .iter()
        .filter(|r| fsutil::ext(&r.path) == "xcassets")
        .map(|r| r.path.clone())
        .collect();
    let has_swift = sources.iter().any(|(p, _)| fsutil::ext(p) == "swift");
    if has_swift
        && !catalogs.is_empty()
        && (s.bool("ASSETCATALOG_COMPILER_GENERATE_SWIFT_ASSET_SYMBOL_EXTENSIONS")
            || s.get_opt("ASSETCATALOG_COMPILER_GENERATE_SWIFT_ASSET_SYMBOL_EXTENSIONS")
                .is_none()
                && s.bool("ASSETCATALOG_COMPILER_GENERATE_ASSET_SYMBOLS"))
    {
        let path = derived_src.join("GeneratedAssetSymbols.swift");
        fsutil::write_if_changed(&path, resources::asset_symbols(&catalogs, false))?;
        sources.push((path, None));
    }

    // Packages this target (and its static-library dependencies) pull in.
    let mut pkg_products: Vec<String> = target
        .package_products
        .iter()
        .map(|p| p.product.clone())
        .collect();
    for d in deps {
        if d.kind == Some(Kind::StaticLib) {
            pkg_products.extend(d.package_products.iter().cloned());
        }
    }
    pkg_products.sort();
    pkg_products.dedup();
    let pkg = ctx.packages.for_products(&pkg_products);

    // ---------------------------------------------------------------- compile
    let mut objects: Vec<PathBuf> = Vec::new();
    let swift_sources: Vec<PathBuf> = sources
        .iter()
        .filter(|(p, _)| fsutil::ext(p) == "swift")
        .map(|(p, _)| p.clone())
        .collect();
    let c_sources: Vec<(PathBuf, Option<String>)> = sources
        .iter()
        .filter(|(p, _)| {
            matches!(
                fsutil::ext(p).as_str(),
                "m" | "mm" | "c" | "cc" | "cpp" | "cxx" | "s"
            )
        })
        .cloned()
        .collect();
    let base = project.dir.clone();
    let mut header_paths: Vec<PathBuf> = search_paths(&s, "HEADER_SEARCH_PATHS", &base)
        .into_iter()
        .chain(search_paths(&s, "USER_HEADER_SEARCH_PATHS", &base))
        .collect();
    // Xcode's header map: the project's headers by bare name.
    if s.get("USE_HEADERMAP") != "NO" {
        for d in project.header_dirs() {
            if !header_paths.contains(&d) {
                header_paths.push(d);
            }
        }
    }
    let fw_paths: Vec<PathBuf> = std::iter::once(products.clone())
        .chain(search_paths(&s, "FRAMEWORK_SEARCH_PATHS", &base))
        .collect();
    let mut cc_common: Vec<String> = vec![
        "-target".into(),
        triple.clone(),
        "-isysroot".into(),
        ctx.sdk.sdk.display().to_string(),
        "-resource-dir".into(),
        ctx.sdk.clang_resource.display().to_string(),
    ];
    for d in s.list("GCC_PREPROCESSOR_DEFINITIONS") {
        if !d.is_empty() {
            cc_common.push(format!("-D{d}"));
        }
    }
    cc_common.push(format!("-I{}", products.join("include").display()));
    cc_common.push(format!("-I{}", derived_src.display()));
    for h in &header_paths {
        cc_common.push(format!("-I{}", h.display()));
    }
    for f in &fw_paths {
        cc_common.push(format!("-F{}", f.display()));
    }
    cc_common.extend(pkg.cc_flags.iter().cloned());

    let swift_header = objdir.join(format!("{module}-Swift.h"));
    let emit_module = matches!(kind, Kind::Framework | Kind::StaticLib | Kind::DynamicLib);
    if !swift_sources.is_empty() {
        let mut args: Vec<String> = vec![
            "-module-name".into(),
            module.clone(),
            "-target".into(),
            triple.clone(),
            "-sdk".into(),
            ctx.sdk.sdk.display().to_string(),
            "-resource-dir".into(),
            ctx.sdk.swift_resource.display().to_string(),
            "-swift-version".into(),
            swift_version_flag(&s.get("SWIFT_VERSION")),
            "-module-cache-path".into(),
            ctx.module_cache.display().to_string(),
            "-I".into(),
            products.display().to_string(),
            "-F".into(),
            products.display().to_string(),
            "-j".into(),
            ctx.jobs.to_string(),
            "-no-color-diagnostics".into(),
        ];
        // The macOS-hosted driver enables cross-import overlays (e.g.
        // _MapKit_SwiftUI) for Apple targets by default; the Linux one does not.
        args.push("-Xfrontend".into());
        args.push("-enable-cross-import-overlays".into());
        let opt = s.get("SWIFT_OPTIMIZATION_LEVEL");
        args.push(if opt.is_empty() {
            "-O".into()
        } else {
            opt.clone()
        });
        let wmo = s.get("SWIFT_COMPILATION_MODE") == "wholemodule"
            || s.bool("SWIFT_WHOLE_MODULE_OPTIMIZATION");
        if wmo {
            args.push("-whole-module-optimization".into());
        } else {
            args.push("-enable-batch-mode".into());
            args.push("-incremental".into());
        }
        if s.bool("ENABLE_TESTABILITY") {
            args.push("-enable-testing".into());
        }
        for c in s.list("SWIFT_ACTIVE_COMPILATION_CONDITIONS") {
            if !c.is_empty() {
                args.push(format!("-D{c}"));
            }
        }
        args.extend(swift_feature_flags(&s));
        for d in s.list("GCC_PREPROCESSOR_DEFINITIONS") {
            if !d.is_empty() {
                args.push("-Xcc".into());
                args.push(format!("-D{d}"));
            }
        }
        for p in search_paths(&s, "SWIFT_INCLUDE_PATHS", &base) {
            args.push("-I".into());
            args.push(p.display().to_string());
        }
        for f in fw_paths.iter().skip(1) {
            args.push("-F".into());
            args.push(f.display().to_string());
        }
        for h in &header_paths {
            args.push("-Xcc".into());
            args.push(format!("-I{}", h.display()));
        }
        args.push("-Xcc".into());
        args.push(format!("-I{}", derived_src.display()));
        args.push("-Xcc".into());
        args.push(format!("-I{}", products.join("include").display()));
        if let Some(bh) = s
            .get_opt("SWIFT_OBJC_BRIDGING_HEADER")
            .filter(|v| !v.is_empty())
        {
            let p = if Path::new(&bh).is_absolute() {
                PathBuf::from(&bh)
            } else {
                base.join(&bh)
            };
            args.push("-import-objc-header".into());
            args.push(p.display().to_string());
        }
        if !c_sources.is_empty() || emit_module {
            args.push("-emit-objc-header".into());
            args.push("-emit-objc-header-path".into());
            args.push(swift_header.display().to_string());
        }
        if s.bool("BUILD_LIBRARY_FOR_DISTRIBUTION") {
            args.push("-enable-library-evolution".into());
        }
        if kind == Kind::AppExtension || s.bool("APPLICATION_EXTENSION_API_ONLY") {
            args.push("-application-extension".into());
        }
        if !swift_sources
            .iter()
            .any(|p| fsutil::file_name(p) == "main.swift")
            && matches!(kind, Kind::App | Kind::AppExtension)
        {
            args.push("-parse-as-library".into());
        }
        let module_dir = if kind == Kind::Framework {
            products.join(format!(
                "{}.framework/Modules/{module}.swiftmodule",
                s.get("PRODUCT_NAME")
            ))
        } else {
            products.join(format!("{module}.swiftmodule"))
        };
        if emit_module {
            fsutil::mkdirs(&module_dir)?;
            args.push("-emit-module".into());
            args.push("-emit-module-path".into());
            args.push(
                module_dir
                    .join(format!("{ARCH}-apple-ios-simulator.swiftmodule"))
                    .display()
                    .to_string(),
            );
        }
        args.extend(ctx.tc.plugin_flags());
        args.extend(crate::prebuild::flags(&ctx.module_cache));
        args.extend(pkg.swift_flags.iter().cloned());
        args.extend(expand_list(&s, "OTHER_SWIFT_FLAGS"));
        // Output file map: one object per source.
        let mut ofm = Json::obj().set(
            "",
            Json::obj().set(
                "swift-dependencies",
                objdir
                    .join(format!("{module}-master.swiftdeps"))
                    .display()
                    .to_string(),
            ),
        );
        let mut names: BTreeSet<String> = BTreeSet::new();
        for src in &swift_sources {
            let mut stem = fsutil::stem(src);
            if !names.insert(stem.clone()) {
                stem = format!(
                    "{stem}-{}",
                    &crate::sha::hex(&crate::sha::sha256(src.display().to_string().as_bytes()))
                        [..8]
                );
                names.insert(stem.clone());
            }
            let obj = objdir.join(format!("{stem}.o"));
            ofm = ofm.set(
                &src.display().to_string(),
                Json::obj()
                    .set("object", obj.display().to_string())
                    .set(
                        "swift-dependencies",
                        objdir
                            .join(format!("{stem}.swiftdeps"))
                            .display()
                            .to_string(),
                    )
                    .set(
                        "dependencies",
                        objdir.join(format!("{stem}.d")).display().to_string(),
                    ),
            );
            objects.push(obj);
        }
        let ofm_path = objdir.join(format!("{module}-OutputFileMap.json"));
        fsutil::write_if_changed(&ofm_path, ofm.pretty())?;
        let list_path = objdir.join(format!("{module}.SwiftFileList"));
        fsutil::write_if_changed(
            &list_path,
            swift_sources
                .iter()
                .map(|p| {
                    format!(
                        "\"{}\"",
                        p.display()
                            .to_string()
                            .replace('\\', "\\\\")
                            .replace('"', "\\\"")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )?;
        args.push("-output-file-map".into());
        args.push(ofm_path.display().to_string());
        args.push("-c".into());
        args.push(format!("@{}", list_path.display()));
        ctx.log.step(format!(
            "  swiftc: {} file(s){}",
            swift_sources.len(),
            if wmo { ", whole module" } else { "" }
        ));
        Tool::new(&ctx.tc.swiftc, format!("Swift compile of {}", target.name))
            .args(&args)
            .cwd(&project.dir)
            .run(ctx.req.verbose)?;
    }
    for (src, flags) in &c_sources {
        let ext = fsutil::ext(src);
        let obj = objdir.join(format!(
            "{}-{}.o",
            fsutil::stem(src),
            &crate::sha::hex(&crate::sha::sha256(src.display().to_string().as_bytes()))[..6]
        ));
        let mut args = cc_common.clone();
        let cxx = matches!(ext.as_str(), "mm" | "cc" | "cpp" | "cxx");
        let objc = matches!(ext.as_str(), "m" | "mm");
        if cxx {
            let std = s.get("CLANG_CXX_LANGUAGE_STANDARD");
            args.push(format!(
                "-std={}",
                if std.is_empty() {
                    "gnu++20".into()
                } else {
                    std
                }
            ));
            let lib = s.get("CLANG_CXX_LIBRARY");
            args.push(format!(
                "-stdlib={}",
                if lib.is_empty() { "libc++".into() } else { lib }
            ));
        } else if ext == "c" || ext == "m" {
            let std = s.get("GCC_C_LANGUAGE_STANDARD");
            if !std.is_empty() && std != "compiler-default" {
                args.push(format!("-std={std}"));
            }
        }
        if objc {
            if s.bool("CLANG_ENABLE_OBJC_ARC") {
                args.push("-fobjc-arc".into());
            }
            if s.bool("CLANG_ENABLE_OBJC_WEAK") {
                args.push("-fobjc-weak".into());
            }
        }
        if s.bool("CLANG_ENABLE_MODULES") {
            args.push("-fmodules".into());
            args.push(format!(
                "-fmodules-cache-path={}",
                ctx.module_cache.join("clang").display()
            ));
        }
        let o = s.get("GCC_OPTIMIZATION_LEVEL");
        args.push(format!("-O{}", if o.is_empty() { "s".into() } else { o }));
        args.push(format!("-I{}", objdir.display()));
        if let Some(pch) = s.get_opt("GCC_PREFIX_HEADER").filter(|v| !v.is_empty()) {
            let p = if Path::new(&pch).is_absolute() {
                PathBuf::from(&pch)
            } else {
                base.join(&pch)
            };
            args.push("-include".into());
            args.push(p.display().to_string());
        }
        args.extend(expand_list(&s, "OTHER_CFLAGS"));
        if cxx {
            args.extend(expand_list(&s, "OTHER_CPLUSPLUSFLAGS"));
        }
        if let Some(f) = flags {
            args.extend(settings::split_words(&s.expand(f)));
        }
        args.push("-c".into());
        args.push(src.display().to_string());
        args.push("-o".into());
        args.push(obj.display().to_string());
        Tool::new(&ctx.tc.clang, format!("compile {}", fsutil::file_name(src)))
            .args(&args)
            .cwd(&project.dir)
            .run(ctx.req.verbose)?;
        objects.push(obj);
    }

    // ---------------------------------------------------------------- products
    let exe_name = s.get("EXECUTABLE_NAME");
    if kind == Kind::StaticLib {
        // Linked directly into dependents (Xcode links static library objects too).
        if !swift_sources.is_empty() && swift_header.is_file() {
            fsutil::copy_tree(
                &swift_header,
                &products
                    .join("include")
                    .join(&module)
                    .join(fsutil::file_name(&swift_header)),
                &|_| false,
            )?;
        }
        return Ok(Built {
            kind: Some(kind),
            objects: objects
                .into_iter()
                .chain(
                    deps.iter()
                        .filter(|d| d.kind == Some(Kind::StaticLib))
                        .flat_map(|d| d.objects.clone()),
                )
                .collect(),
            product: None,
            package_products: pkg_products,
        });
    }
    let bundle = match kind {
        Kind::DynamicLib => products.clone(),
        _ => products.join(s.get("WRAPPER_NAME")),
    };
    if !matches!(kind, Kind::DynamicLib) {
        fsutil::remove(&bundle.join("_CodeSignature"))?;
        fsutil::mkdirs(&bundle)?;
    }
    let exe_path = bundle.join(&exe_name);

    // Link.
    let link_needed = !objects.is_empty()
        || matches!(
            kind,
            Kind::App | Kind::AppExtension | Kind::Framework | Kind::DynamicLib
        );
    let mut entitlements: Option<Plist> = None;
    if matches!(kind, Kind::App | Kind::AppExtension) {
        let mut ents = Plist::dict();
        if let Some(e) = s
            .get_opt("CODE_SIGN_ENTITLEMENTS")
            .filter(|v| !v.is_empty())
        {
            let p = if Path::new(&e).is_absolute() {
                PathBuf::from(&e)
            } else {
                base.join(&e)
            };
            match std::fs::read(&p).ok().and_then(|d| Plist::parse(&d).ok()) {
                Some(mut user) => {
                    if let Plist::Dict(_) = user {
                        expand_plist(&mut user, &s);
                        ents = user;
                    }
                }
                None => ctx.warnings.push(format!(
                    "entitlements file {} could not be read",
                    p.display()
                )),
            }
        }
        let bundle_id = s.get("PRODUCT_BUNDLE_IDENTIFIER");
        ents.insert(
            "application-identifier",
            format!("FAKETEAMID.{bundle_id}").into(),
        );
        entitlements = Some(ents);
    }
    if link_needed {
        let mut largs: Vec<String> = vec![
            "-arch".into(),
            ARCH.into(),
            "-platform_version".into(),
            "ios-simulator".into(),
            dt.clone(),
            ctx.sdk.version.clone(),
            "-syslibroot".into(),
            ctx.sdk.sdk.display().to_string(),
            "-o".into(),
            exe_path.display().to_string(),
            "-L".into(),
            ctx.sdk
                .swift_resource
                .join("iphonesimulator")
                .display()
                .to_string(),
            "-L".into(),
            ctx.sdk.sdk.join("usr/lib/swift").display().to_string(),
            "-L".into(),
            products.display().to_string(),
            "-F".into(),
            products.display().to_string(),
            "-rpath".into(),
            "/usr/lib/swift".into(),
        ];
        match kind {
            Kind::Framework | Kind::DynamicLib => {
                largs.push("-dylib".into());
                largs.push("-install_name".into());
                let install = s.get("LD_DYLIB_INSTALL_NAME");
                largs.push(
                    if install.is_empty() || install.starts_with("/") && !install.starts_with("/@")
                    {
                        format!("@rpath/{}", s.get("EXECUTABLE_PATH"))
                    } else {
                        install.trim_start_matches('/').to_string()
                    },
                );
            }
            Kind::Bundle => largs.push("-bundle".into()),
            Kind::AppExtension => {
                largs.push("-e".into());
                largs.push("_NSExtensionMain".into());
                largs.push("-application_extension".into());
            }
            _ => {}
        }
        for r in expand_list(&s, "LD_RUNPATH_SEARCH_PATHS") {
            largs.push("-rpath".into());
            largs.push(r);
        }
        if s.bool("DEAD_CODE_STRIPPING") {
            largs.push("-dead_strip".into());
        }
        for p in search_paths(&s, "LIBRARY_SEARCH_PATHS", &base) {
            largs.push("-L".into());
            largs.push(p.display().to_string());
        }
        for f in fw_paths.iter().skip(1) {
            largs.push("-F".into());
            largs.push(f.display().to_string());
        }
        if let Some(ents) = &entitlements {
            let xml = temp.join(format!("{}-Simulated.xcent", s.get("WRAPPER_NAME")));
            let der = temp.join(format!("{}-Simulated.xcent.der", s.get("WRAPPER_NAME")));
            fsutil::write_if_changed(&xml, ents.to_xml())?;
            fsutil::write_if_changed(&der, sign::der_entitlements(ents))?;
            largs.extend([
                "-sectcreate".into(),
                "__TEXT".into(),
                "__entitlements".into(),
                xml.display().to_string(),
            ]);
            largs.extend([
                "-sectcreate".into(),
                "__TEXT".into(),
                "__ents_der".into(),
                der.display().to_string(),
            ]);
        }
        let filelist = objdir.join(format!("{module}.LinkFileList"));
        let mut all_objects = objects.clone();
        for d in deps {
            if d.kind == Some(Kind::StaticLib) {
                all_objects.extend(d.objects.iter().cloned());
            }
        }
        all_objects.extend(pkg.objects.iter().cloned());
        let mut uniq = BTreeSet::new();
        all_objects.retain(|o| uniq.insert(o.clone()));
        fsutil::write_if_changed(
            &filelist,
            all_objects
                .iter()
                .map(|o| o.display().to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )?;
        largs.push("-filelist".into());
        largs.push(filelist.display().to_string());
        // Frameworks phase.
        for f in &frameworks {
            if f.package_product.is_some() {
                continue;
            }
            let name = fsutil::file_name(&f.path);
            let weak = f.attributes.iter().any(|a| a == "Weak");
            match fsutil::ext(&f.path).as_str() {
                "framework" => {
                    if !f.sdk_relative
                        && !f.built_product
                        && let Some(dir) = f.path.parent()
                    {
                        largs.push("-F".into());
                        largs.push(dir.display().to_string());
                    }
                    largs.push(if weak {
                        "-weak_framework".into()
                    } else {
                        "-framework".into()
                    });
                    largs.push(fsutil::stem(&f.path));
                }
                "xcframework" => {
                    if let Some((slice, lib)) = xcframework_slice(&f.path)? {
                        if fsutil::ext(&lib) == "framework" {
                            largs.push("-F".into());
                            largs.push(slice.display().to_string());
                            largs.push("-framework".into());
                            largs.push(fsutil::stem(&lib));
                        } else {
                            largs.push(lib.display().to_string());
                        }
                    } else {
                        ctx.warnings.push(format!(
                            "{} has no ios-simulator arm64 slice",
                            f.path.display()
                        ));
                    }
                }
                "tbd" | "dylib" if f.sdk_relative => {
                    let stem = fsutil::stem(&f.path);
                    largs.push(format!("-l{}", stem.trim_start_matches("lib")));
                }
                "a" if f.built_product => {}
                "a" | "dylib" | "tbd" => largs.push(f.path.display().to_string()),
                _ if name.is_empty() => {}
                _ => {}
            }
        }
        largs.extend(pkg.link_flags.iter().cloned());
        largs.extend(translate_ldflags(&expand_list(&s, "OTHER_LDFLAGS"), &base));
        largs.push("-lSystem".into());
        largs.push("-lobjc".into());
        let rt = ctx.sdk.clang_rt();
        if rt.is_file() {
            largs.push(rt.display().to_string());
        }
        ctx.log.step(format!(
            "  ld64.lld: {} object(s) → {}",
            all_objects.len(),
            exe_path
                .strip_prefix(&products)
                .unwrap_or(&exe_path)
                .display()
        ));
        Tool::new(&ctx.tc.ld64, format!("link {}", target.name))
            .args(&largs)
            .run(ctx.req.verbose)?;
    }

    if kind == Kind::DynamicLib {
        sign::sign_bundle(&exe_path, None)?;
        return Ok(Built {
            kind: Some(kind),
            objects: Vec::new(),
            product: Some(exe_path),
            package_products: pkg_products,
        });
    }

    // ---------------------------------------------------------------- bundle
    let bundle_id = s.get("PRODUCT_BUNDLE_IDENTIFIER");
    let res = resources::process(
        &resources::Context {
            bundle: &bundle,
            work: &temp,
            deployment_target: &dt,
            module: &module,
            app_icon: s
                .get_opt("ASSETCATALOG_COMPILER_APPICON_NAME")
                .filter(|v| !v.is_empty()),
            accent_color: s
                .get_opt("ASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME")
                .filter(|v| !v.is_empty()),
            actool: ctx.tc.actool.as_deref(),
            development_region: &s.get("DEVELOPMENT_LANGUAGE"),
            verbose: ctx.req.verbose,
        },
        &resources,
    )?;
    ctx.warnings.extend(res.warnings);
    let package_type = s.get("PRODUCT_BUNDLE_PACKAGE_TYPE");
    let mut info = infoplist::process(
        &infoplist::Context {
            settings: &s,
            sdk: ctx.sdk,
            executable: &exe_name,
            bundle_id: &bundle_id,
            package_type: &package_type,
            deployment_target: &dt,
            is_app: kind == Kind::App,
        },
        info_plist_file.as_deref().filter(|p| p.is_file()),
    )?;
    if let Some(p) = &info_plist_file
        && !p.is_file()
    {
        if s.bool("GENERATE_INFOPLIST_FILE") {
            ctx.warnings.push(format!(
                "INFOPLIST_FILE {} does not exist; generated one",
                p.display()
            ));
        } else {
            return Err(fail(format!(
                "INFOPLIST_FILE {} does not exist",
                p.display()
            )));
        }
    }
    infoplist::merge(&mut info, &res.partial_info_plist);
    fsutil::write(&bundle.join("Info.plist"), info.to_xml())?;
    if kind == Kind::App {
        fsutil::write_if_changed(&bundle.join("PkgInfo"), "APPL????")?;
    }

    // Package resource bundles and dynamic package frameworks.
    for b in &pkg.resource_bundles {
        let dest = bundle.join(fsutil::file_name(b));
        fsutil::remove(&dest)?;
        fsutil::copy_tree(b, &dest, &|_| false)?;
    }
    let fw_dir = bundle.join("Frameworks");
    for f in &pkg.embed {
        let dest = fw_dir.join(fsutil::file_name(f));
        fsutil::remove(&dest)?;
        fsutil::copy_tree(f, &dest, &|_| false)?;
    }

    // Copy-files phases: embed frameworks, extensions, other files.
    for (spec, dst_path, files) in &copies {
        let dest_root = match spec {
            10 => bundle.join("Frameworks"),
            13 => bundle.join("PlugIns"),
            7 | 1 => bundle.join(s.expand(dst_path)),
            16 => bundle.join("Extensions"),
            6 => bundle.join(s.expand(dst_path)),
            _ => bundle.join(s.expand(dst_path)),
        };
        for f in files {
            if f.package_product.is_some() {
                continue;
            }
            let src = if f.built_product {
                products.join(&f.path)
            } else if fsutil::ext(&f.path) == "xcframework" {
                match xcframework_slice(&f.path)? {
                    Some((_, lib)) if fsutil::ext(&lib) == "framework" => lib,
                    _ => continue,
                }
            } else {
                f.path.clone()
            };
            if !src.exists() {
                ctx.warnings
                    .push(format!("{} to embed does not exist", src.display()));
                continue;
            }
            let dest = dest_root.join(fsutil::file_name(&src));
            fsutil::remove(&dest)?;
            fsutil::copy_tree(&src, &dest, &|rel| {
                let n = fsutil::file_name(rel);
                n == "Headers" || n == "PrivateHeaders" || n == ".DS_Store"
            })?;
        }
    }
    // Swift runtime libraries are in the simulator's OS: nothing to copy (iOS 13+).

    if !ctx.req.skip_scripts {
        for sc in &scripts_after {
            run_script(ctx, &s, sc)?;
        }
    }

    if !exe_path.is_file() {
        return Err(fail(format!("{}: no executable was produced", target.name)));
    }
    // Like Xcode for the simulator: entitlements live in the __entitlements
    // sections linked above, not in the ad-hoc signature (the simulator
    // refuses ad-hoc signatures that claim entitlements).
    let _ = &entitlements;
    sign::sign_bundle(&bundle, None)?;
    Ok(Built {
        kind: Some(kind),
        objects: Vec::new(),
        product: Some(bundle),
        package_products: pkg_products,
    })
}

fn expand_plist(p: &mut Plist, s: &Settings) {
    match p {
        Plist::Str(v) if v.contains('$') => *v = s.expand(v),
        Plist::Arr(a) => a.iter_mut().for_each(|x| expand_plist(x, s)),
        Plist::Dict(m) => m.values_mut().for_each(|x| expand_plist(x, s)),
        _ => {}
    }
}

/// OTHER_LDFLAGS are written for the clang driver; pass what ld64.lld takes.
fn translate_ldflags(flags: &[String], base: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        let f = &flags[i];
        if let Some(rest) = f.strip_prefix("-Wl,") {
            out.extend(rest.split(',').map(str::to_string));
        } else if f == "-Xlinker" {
            if let Some(n) = flags.get(i + 1) {
                out.push(n.clone());
                i += 1;
            }
        } else if f == "-alias" {
            if let (Some(a), Some(b)) = (flags.get(i + 1), flags.get(i + 2)) {
                out.extend([f.clone(), a.clone(), b.clone()]);
                i += 2;
            }
        } else if f == "-framework"
            || f == "-weak_framework"
            || f == "-force_load"
            || f == "-l"
            || f == "-L"
            || f == "-F"
            || f == "-filelist"
        {
            out.push(f.clone());
            if let Some(n) = flags.get(i + 1) {
                out.push(n.clone());
                i += 1;
            }
        } else if f == "-ObjC"
            || f == "-all_load"
            || f.starts_with("-l")
            || f.starts_with("-L")
            || f.starts_with("-F")
        {
            if f.starts_with("-L") && f.len() > 2 && !Path::new(&f[2..]).is_absolute() {
                out.push(format!("-L{}", base.join(&f[2..]).display()));
            } else {
                out.push(f.clone());
            }
        } else if f.ends_with(".a")
            || f.ends_with(".o")
            || f.ends_with(".dylib")
            || f.ends_with(".tbd")
        {
            out.push(f.clone());
        }
        // Other clang-driver flags (-fprofile-*, -fsanitize, ...) do not reach the linker.
        i += 1;
    }
    out
}

/// The ios-arm64 simulator slice of an .xcframework: (slice dir, library path).
pub fn xcframework_slice(xcf: &Path) -> Result<Option<(PathBuf, PathBuf)>, ApiError> {
    let info = match std::fs::read(xcf.join("Info.plist"))
        .ok()
        .and_then(|d| Plist::parse(&d).ok())
    {
        Some(i) => i,
        None => return Ok(None),
    };
    let Some(Plist::Arr(libs)) = info.get("AvailableLibraries") else {
        return Ok(None);
    };
    for l in libs {
        let platform = l.str("SupportedPlatform").unwrap_or("");
        let variant = l.str("SupportedPlatformVariant").unwrap_or("");
        let archs: Vec<&str> = match l.get("SupportedArchitectures") {
            Some(Plist::Arr(a)) => a
                .iter()
                .filter_map(|x| {
                    if let Plist::Str(s) = x {
                        Some(s.as_str())
                    } else {
                        None
                    }
                })
                .collect(),
            _ => Vec::new(),
        };
        if platform == "ios" && variant == "simulator" && archs.contains(&ARCH) {
            let id = l.str("LibraryIdentifier").unwrap_or("");
            let path = l.str("LibraryPath").unwrap_or("");
            let slice = xcf.join(id);
            return Ok(Some((slice.clone(), slice.join(path))));
        }
    }
    Ok(None)
}

fn run_script(ctx: &mut Ctx, s: &Settings, phase: &Phase) -> Result<(), ApiError> {
    let Phase::Script {
        name,
        shell,
        script,
        ..
    } = phase
    else {
        return Ok(());
    };
    ctx.log.step(format!("  script: {name}"));
    let shell = if shell.is_empty() {
        "/bin/sh".to_string()
    } else {
        shell.clone()
    };
    let (program, mut pre): (String, Vec<String>) =
        match shell.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["/usr/bin/env", rest @ ..] if !rest.is_empty() => (
                rest[0].to_string(),
                rest[1..].iter().map(|x| x.to_string()).collect(),
            ),
            [one] if Path::new(one).is_file() => (one.to_string(), Vec::new()),
            [one] => (fsutil::file_name(Path::new(one)), Vec::new()),
            _ => ("/bin/sh".into(), Vec::new()),
        };
    let file = PathBuf::from(s.get("TARGET_TEMP_DIR")).join(format!(
        "Script-{}.sh",
        &crate::sha::hex(&crate::sha::sha256(script.as_bytes()))[..8]
    ));
    fsutil::write(&file, script)?;
    pre.push(file.display().to_string());
    let mut cmd = std::process::Command::new(&program);
    cmd.args(&pre).current_dir(s.get("SRCROOT"));
    for name in s.names() {
        if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            cmd.env(&name, s.get(&name));
        }
    }
    let out = cmd.output();
    match out {
        Ok(o) if o.status.success() => {
            if ctx.req.verbose {
                eprint!("{}", String::from_utf8_lossy(&o.stdout));
            }
            Ok(())
        }
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stderr).to_string()
                + &String::from_utf8_lossy(&o.stdout);
            ctx.warnings.push(format!(
                "run-script phase \"{name}\" failed on Linux ({}); continuing (it usually calls a macOS-only tool). Output: {}",
                o.status,
                fsutil::tail(text.trim(), 5).replace('\n', " | ")
            ));
            Ok(())
        }
        Err(e) => {
            ctx.warnings.push(format!(
                "run-script phase \"{name}\" could not start ({program}: {e}); skipped"
            ));
            Ok(())
        }
    }
}
