//! .xcodeproj / .xcworkspace model: targets, build phases, file references,
//! file-system synchronized groups (Xcode 16+), variant groups, Swift package
//! references, configurations and schemes.
use crate::fsutil;
use crate::pbx;
use crate::settings::{self, Level};
use crate::xml;
use sabled::error::ApiError;
use sabled::json::Json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub struct Project {
    /// The .xcodeproj directory.
    pub path: PathBuf,
    /// SRCROOT: the directory holding the .xcodeproj (or projectDirPath).
    pub dir: PathBuf,
    pub name: String,
    objects: BTreeMap<String, Json>,
    root: String,
    parents: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub product_type: String,
    pub product_name: String,
    pub config_list: String,
    pub phases: Vec<String>,
    pub dependencies: Vec<String>,
    pub package_products: Vec<PackageProduct>,
    pub sync_groups: Vec<String>,
    pub legacy: bool,
}

#[derive(Clone, Debug)]
pub struct PackageProduct {
    pub product: String,
    /// A build tool plugin (`plugin:` products), not linked.
    pub plugin: bool,
    /// The XCRemoteSwiftPackageReference / XCLocalSwiftPackageReference id, if any.
    pub package: Option<String>,
}

#[derive(Clone, Debug)]
pub enum PackageRef {
    Remote {
        id: String,
        url: String,
        requirement: Json,
    },
    Local {
        id: String,
        path: PathBuf,
    },
}

/// A file as a build phase sees it.
#[derive(Clone, Debug)]
pub struct FileItem {
    pub path: PathBuf,
    /// For localized resources: the .lproj language ("Base", "en", ...).
    pub region: Option<String>,
    /// The PBXFileReference's lastKnownFileType / explicitFileType.
    pub file_type: String,
    /// Set for framework phase entries that are Swift package products.
    pub package_product: Option<String>,
    /// `settings = { ATTRIBUTES = (...) }` of the build file (CodeSignOnCopy, Weak, ...).
    pub attributes: Vec<String>,
    /// COMPILER_FLAGS on the build file.
    pub compiler_flags: Option<String>,
    /// The source tree was BUILT_PRODUCTS_DIR (a product of another target).
    pub built_product: bool,
    /// SDKROOT-relative (System/Library/Frameworks/X.framework, usr/lib/libz.tbd).
    pub sdk_relative: bool,
}

#[derive(Clone, Debug)]
pub enum Phase {
    Sources(Vec<FileItem>),
    Resources(Vec<FileItem>),
    Frameworks(Vec<FileItem>),
    Headers(Vec<FileItem>),
    CopyFiles {
        name: String,
        dst_subfolder: u32,
        dst_path: String,
        files: Vec<FileItem>,
    },
    Script {
        name: String,
        shell: String,
        script: String,
        inputs: Vec<String>,
        outputs: Vec<String>,
        always: bool,
    },
}

fn strs(v: Option<&Json>) -> Vec<String> {
    v.map(|a| {
        a.as_array()
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    })
    .unwrap_or_default()
}

impl Project {
    pub fn load(path: &Path) -> Result<Project, ApiError> {
        let pbxproj = path.join("project.pbxproj");
        let text = fsutil::read_text(&pbxproj).map_err(|_| {
            ApiError::invalid(format!(
                "{} has no project.pbxproj (Xcode's JSON .xcproj format is not supported yet)",
                path.display()
            ))
        })?;
        let v = pbx::parse(&text)
            .map_err(|e| ApiError::invalid(format!("{}: {e}", pbxproj.display())))?;
        let objects = match v.get("objects") {
            Some(Json::Obj(m)) => m.clone(),
            _ => {
                return Err(ApiError::invalid(format!(
                    "{}: no objects",
                    pbxproj.display()
                )));
            }
        };
        let root = v.str("rootObject").unwrap_or("").to_string();
        let mut parents = BTreeMap::new();
        for (id, o) in &objects {
            for c in strs(o.get("children")) {
                parents.insert(c, id.clone());
            }
        }
        let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let proj_dir_path = objects
            .get(&root)
            .and_then(|r| r.str("projectDirPath"))
            .filter(|p| !p.is_empty())
            .map(|p| base.join(p))
            .unwrap_or(base);
        Ok(Project {
            name: fsutil::stem(path),
            path: path.to_path_buf(),
            dir: fsutil::normalize(&proj_dir_path),
            objects,
            root,
            parents,
        })
    }

    pub fn obj(&self, id: &str) -> Option<&Json> {
        self.objects.get(id)
    }
    fn root_obj(&self) -> &Json {
        self.obj(&self.root).unwrap_or(&Json::Null)
    }

    pub fn targets(&self) -> Vec<Target> {
        strs(self.root_obj().get("targets"))
            .iter()
            .filter_map(|id| self.target(id))
            .collect()
    }

    pub fn target(&self, id: &str) -> Option<Target> {
        let o = self.obj(id)?;
        let isa = o.str("isa")?;
        if isa != "PBXNativeTarget" && isa != "PBXLegacyTarget" && isa != "PBXAggregateTarget" {
            return None;
        }
        let dependencies = strs(o.get("dependencies"))
            .iter()
            .filter_map(|d| {
                let dep = self.obj(d)?;
                if let Some(t) = dep.str("target") {
                    return Some(t.to_string());
                }
                let proxy = self.obj(dep.str("targetProxy")?)?;
                Some(format!(
                    "proxy:{}:{}",
                    proxy.str("containerPortal").unwrap_or(""),
                    proxy.str("remoteGlobalIDString")?
                ))
            })
            .collect();
        // Package products: packageProductDependencies, plus productRef build
        // files in any phase (older projects list products only there).
        let mut refs = strs(o.get("packageProductDependencies"));
        for ph in strs(o.get("buildPhases")) {
            for bf in strs(self.obj(&ph).and_then(|x| x.get("files"))) {
                if let Some(pr) = self.obj(&bf).and_then(|b| b.str("productRef"))
                    && !refs.iter().any(|r| r == pr)
                {
                    refs.push(pr.to_string());
                }
            }
        }
        let mut package_products: Vec<PackageProduct> = refs
            .iter()
            .filter_map(|p| {
                let pd = self.obj(p)?;
                let raw = pd.str("productName")?;
                Some(PackageProduct {
                    plugin: raw.starts_with("plugin:"),
                    product: raw.trim_start_matches("plugin:").to_string(),
                    package: pd.str("package").map(str::to_string),
                })
            })
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        package_products.retain(|p| seen.insert((p.product.clone(), p.package.clone())));
        Some(Target {
            id: id.to_string(),
            name: o.str("name").unwrap_or("").to_string(),
            product_type: o.str("productType").unwrap_or("").to_string(),
            product_name: o.str("productName").unwrap_or("").to_string(),
            config_list: o.str("buildConfigurationList").unwrap_or("").to_string(),
            phases: strs(o.get("buildPhases")),
            dependencies,
            package_products,
            sync_groups: strs(o.get("fileSystemSynchronizedGroups")),
            legacy: isa != "PBXNativeTarget",
        })
    }

    pub fn target_named(&self, name: &str) -> Option<Target> {
        self.targets().into_iter().find(|t| t.name == name)
    }

    pub fn configuration_names(&self) -> Vec<String> {
        let list = self.root_obj().str("buildConfigurationList").unwrap_or("");
        self.obj(list)
            .map(|l| {
                strs(l.get("buildConfigurations"))
                    .iter()
                    .filter_map(|c| self.obj(c)?.str("name").map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn default_configuration(&self) -> String {
        let list = self.root_obj().str("buildConfigurationList").unwrap_or("");
        self.obj(list)
            .and_then(|l| l.str("defaultConfigurationName"))
            .unwrap_or("Release")
            .to_string()
    }

    /// (xcconfig level, buildSettings level) of `config` in a configuration list.
    fn config_levels(&self, list: &str, config: &str) -> Result<(Option<Level>, Level), ApiError> {
        let Some(l) = self.obj(list) else {
            return Ok((None, Level::new()));
        };
        let cfgs = strs(l.get("buildConfigurations"));
        let chosen = cfgs
            .iter()
            .find(|c| self.obj(c).and_then(|o| o.str("name")) == Some(config))
            .or_else(|| {
                let def = l.str("defaultConfigurationName").unwrap_or("");
                cfgs.iter()
                    .find(|c| self.obj(c).and_then(|o| o.str("name")) == Some(def))
            });
        let Some(chosen) = chosen else {
            return Ok((None, Level::new()));
        };
        let c = self.obj(chosen).unwrap();
        let mut level = Level::new();
        if let Some(Json::Obj(m)) = c.get("buildSettings") {
            for (k, v) in m {
                let value = match v {
                    Json::Str(s) => s.clone(),
                    Json::Arr(a) => a
                        .iter()
                        .filter_map(|x| x.as_str())
                        .map(quote_word)
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => continue,
                };
                level.set(k, value);
            }
        }
        let mut xc = None;
        if let Some(r) = c.str("baseConfigurationReference") {
            if let Some(path) = self.file_path(r) {
                let mut l = Level::new();
                settings::read_xcconfig(&path, &mut l, 0)?;
                xc = Some(l);
            }
        } else if let (Some(anchor), Some(rel)) = (
            c.str("baseConfigurationReferenceAnchor"),
            c.str("baseConfigurationReferenceRelativePath"),
        ) && let Some(dir) = self.file_path(anchor)
        {
            let mut l = Level::new();
            settings::read_xcconfig(&dir.join(rel), &mut l, 0)?;
            xc = Some(l);
        }
        Ok((xc, level))
    }

    /// Levels contributed by the project and the target, lowest first.
    pub fn levels(&self, target: &Target, config: &str) -> Result<Vec<Level>, ApiError> {
        let list = self
            .root_obj()
            .str("buildConfigurationList")
            .unwrap_or("")
            .to_string();
        let (pxc, p) = self.config_levels(&list, config)?;
        let (txc, t) = self.config_levels(&target.config_list, config)?;
        let mut out = Vec::new();
        out.extend(pxc);
        out.push(p);
        out.extend(txc);
        out.push(t);
        Ok(out)
    }

    /// Absolute path of a file reference / group, resolving sourceTree chains.
    pub fn file_path(&self, id: &str) -> Option<PathBuf> {
        self.file_path_depth(id, 0)
    }

    fn file_path_depth(&self, id: &str, depth: usize) -> Option<PathBuf> {
        if depth > 64 {
            return None;
        }
        let o = self.obj(id)?;
        let path = o.str("path").unwrap_or("");
        let tree = o.str("sourceTree").unwrap_or("<group>");
        let base = match tree {
            "<absolute>" => PathBuf::from("/"),
            "SOURCE_ROOT" => self.dir.clone(),
            "<group>" => {
                if id == self.root_obj().str("mainGroup").unwrap_or("") {
                    self.dir.clone()
                } else {
                    match self.parents.get(id) {
                        Some(p) => self.file_path_depth(p, depth + 1)?,
                        None => self.dir.clone(),
                    }
                }
            }
            other => PathBuf::from(format!("$({other})")),
        };
        Some(fsutil::normalize(&base.join(path)))
    }

    pub fn source_tree(&self, id: &str) -> &str {
        self.obj(id)
            .and_then(|o| o.str("sourceTree"))
            .unwrap_or("<group>")
    }

    pub fn packages(&self) -> Vec<PackageRef> {
        strs(self.root_obj().get("packageReferences"))
            .iter()
            .filter_map(|id| self.package(id))
            .collect()
    }

    pub fn package(&self, id: &str) -> Option<PackageRef> {
        let o = self.obj(id)?;
        match o.str("isa")? {
            "XCRemoteSwiftPackageReference" => Some(PackageRef::Remote {
                id: id.to_string(),
                url: o.str("repositoryURL")?.to_string(),
                requirement: o.get("requirement").cloned().unwrap_or_else(Json::obj),
            }),
            "XCLocalSwiftPackageReference" => Some(PackageRef::Local {
                id: id.to_string(),
                path: fsutil::normalize(&self.dir.join(o.str("relativePath")?)),
            }),
            _ => None,
        }
    }

    /// Local packages that live in the project's groups (dragged-in folders with
    /// a Package.swift) — Xcode treats them as local package references.
    /// Folders of every header the project references (file references and
    /// file-system-synchronized folders): what Xcode's header map makes
    /// findable by bare file name (`#import "Name.h"`).
    pub fn header_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self
            .objects
            .iter()
            .filter(|(_, o)| o.str("isa") == Some("PBXFileReference"))
            .filter(|(_, o)| {
                let p = o.str("path").unwrap_or("");
                p.ends_with(".h") || p.ends_with(".hpp")
            })
            .filter_map(|(id, _)| self.file_path(id))
            .filter_map(|p| p.parent().map(Path::to_path_buf))
            .collect();
        for (id, o) in &self.objects {
            if o.str("isa") == Some("PBXFileSystemSynchronizedRootGroup")
                && let Some(root) = self.file_path(id)
            {
                for f in crate::fsutil::walk_files(&root) {
                    if matches!(crate::fsutil::ext(&f).as_str(), "h" | "hpp")
                        && let Some(d) = f.parent()
                    {
                        dirs.push(d.to_path_buf());
                    }
                }
            }
        }
        dirs.sort();
        dirs.dedup();
        dirs
    }

    pub fn group_packages(&self) -> Vec<PathBuf> {
        self.objects
            .iter()
            .filter(|(_, o)| {
                o.str("lastKnownFileType") == Some("wrapper")
                    || o.str("lastKnownFileType") == Some("folder")
            })
            .filter_map(|(id, _)| self.file_path(id))
            .filter(|p| p.join("Package.swift").is_file())
            .chain(
                // Packages inside file-system-synchronized folders (Xcode 16+
                // treats them as local packages): the folder or its subfolders.
                self.objects
                    .iter()
                    .filter(|(_, o)| o.str("isa") == Some("PBXFileSystemSynchronizedRootGroup"))
                    .filter_map(|(id, _)| self.file_path(id))
                    .flat_map(|d| {
                        let mut v = vec![d.clone()];
                        if let Ok(rd) = std::fs::read_dir(&d) {
                            v.extend(rd.flatten().map(|e| e.path()));
                        }
                        v
                    })
                    .filter(|p| p.join("Package.swift").is_file()),
            )
            .collect()
    }

    fn file_item(&self, build_file: &str) -> Vec<FileItem> {
        let Some(bf) = self.obj(build_file) else {
            return Vec::new();
        };
        let mut attributes = Vec::new();
        let mut compiler_flags = None;
        if let Some(s) = bf.get("settings") {
            attributes = strs(s.get("ATTRIBUTES"));
            compiler_flags = s.str("COMPILER_FLAGS").map(str::to_string);
        }
        if let Some(pr) = bf.str("productRef") {
            let name = self
                .obj(pr)
                .and_then(|p| p.str("productName"))
                .unwrap_or("")
                .to_string();
            return vec![FileItem {
                path: PathBuf::new(),
                region: None,
                file_type: "package-product".into(),
                package_product: Some(name),
                attributes,
                compiler_flags,
                built_product: false,
                sdk_relative: false,
            }];
        }
        let Some(fr) = bf.str("fileRef") else {
            return Vec::new();
        };
        self.expand_ref(fr, &attributes, &compiler_flags)
    }

    fn expand_ref(&self, fr: &str, attributes: &[String], flags: &Option<String>) -> Vec<FileItem> {
        let Some(o) = self.obj(fr) else {
            return Vec::new();
        };
        let item = |path: PathBuf, region: Option<String>, ty: &str, tree: &str| FileItem {
            path,
            region,
            file_type: ty.to_string(),
            package_product: None,
            attributes: attributes.to_vec(),
            compiler_flags: flags.clone(),
            built_product: tree == "BUILT_PRODUCTS_DIR",
            sdk_relative: tree == "SDKROOT" || tree == "DEVELOPER_DIR",
        };
        match o.str("isa").unwrap_or("") {
            "PBXVariantGroup" => strs(o.get("children"))
                .iter()
                .filter_map(|c| {
                    let child = self.obj(c)?;
                    let path = self.file_path(c)?;
                    let region = path
                        .parent()
                        .map(fsutil::file_name)
                        .and_then(|n| n.strip_suffix(".lproj").map(str::to_string))
                        .or_else(|| child.str("name").map(str::to_string));
                    Some(item(
                        path,
                        region,
                        child
                            .str("lastKnownFileType")
                            .or(child.str("explicitFileType"))
                            .unwrap_or(""),
                        self.source_tree(c),
                    ))
                })
                .collect(),
            _ => {
                let Some(path) = self.file_path(fr) else {
                    return Vec::new();
                };
                let ty = o
                    .str("lastKnownFileType")
                    .or(o.str("explicitFileType"))
                    .unwrap_or("")
                    .to_string();
                let tree = self.source_tree(fr).to_string();
                let path =
                    if tree == "SDKROOT" || tree == "DEVELOPER_DIR" || tree == "BUILT_PRODUCTS_DIR"
                    {
                        PathBuf::from(o.str("path").unwrap_or(""))
                    } else {
                        path
                    };
                vec![item(path, None, &ty, &tree)]
            }
        }
    }

    pub fn phases(&self, target: &Target) -> Vec<Phase> {
        let mut out = Vec::new();
        for id in &target.phases {
            let Some(o) = self.obj(id) else { continue };
            let files: Vec<FileItem> = strs(o.get("files"))
                .iter()
                .flat_map(|f| self.file_item(f))
                .collect();
            let phase = match o.str("isa").unwrap_or("") {
                "PBXSourcesBuildPhase" => Phase::Sources(files),
                "PBXResourcesBuildPhase" => Phase::Resources(files),
                "PBXFrameworksBuildPhase" => Phase::Frameworks(files),
                "PBXHeadersBuildPhase" => Phase::Headers(files),
                "PBXCopyFilesBuildPhase" => Phase::CopyFiles {
                    name: o.str("name").unwrap_or("Copy Files").to_string(),
                    dst_subfolder: o
                        .str("dstSubfolderSpec")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                    dst_path: o.str("dstPath").unwrap_or("").to_string(),
                    files,
                },
                "PBXShellScriptBuildPhase" => Phase::Script {
                    name: o.str("name").unwrap_or("Run Script").to_string(),
                    shell: o.str("shellPath").unwrap_or("/bin/sh").to_string(),
                    script: o.str("shellScript").unwrap_or("").to_string(),
                    inputs: strs(o.get("inputPaths")),
                    outputs: strs(o.get("outputPaths")),
                    always: o.str("alwaysOutOfDate") == Some("1"),
                },
                _ => continue,
            };
            out.push(phase);
        }
        out
    }

    /// Files a target gets from its file-system synchronized groups, already
    /// classified the way Xcode does: (sources, resources, headers, frameworks).
    pub fn synchronized_files(&self, target: &Target, info_plist: Option<&Path>) -> SyncFiles {
        let mut out = SyncFiles::default();
        let all_targets: Vec<Target> = self.targets();
        for gid in &target.sync_groups {
            let Some(g) = self.obj(gid) else { continue };
            let Some(root) = self.file_path(gid) else {
                continue;
            };
            // Exceptions: membership inverted for the named target.
            let mut excluded: BTreeSet<String> = BTreeSet::new();
            for ex in strs(g.get("exceptions")) {
                let Some(e) = self.obj(&ex) else { continue };
                match e.str("isa").unwrap_or("") {
                    "PBXFileSystemSynchronizedBuildFileExceptionSet" => {
                        if e.str("target") == Some(target.id.as_str()) {
                            excluded.extend(strs(e.get("membershipExceptions")));
                        }
                    }
                    "PBXFileSystemSynchronizedGroupBuildPhaseMembershipExceptionSet" => {
                        // Files moved into a specific phase (headers, copy files): not plain members.
                        excluded.extend(strs(e.get("membershipExceptions")));
                    }
                    _ => {}
                }
            }
            let _ = &all_targets;
            if g.str("isa") == Some("PBXFileSystemSynchronizedRootGroup")
                || g.str("isa") == Some("PBXFileSystemSynchronizedGroup")
            {
                collect_sync(&root, &root, &excluded, info_plist, &mut out);
            }
        }
        // Files from other groups that list this target in an exception set
        // (membership added from a group owned by a different target).
        for (gid, g) in &self.objects {
            if !matches!(g.str("isa"), Some("PBXFileSystemSynchronizedRootGroup"))
                || target.sync_groups.contains(gid)
            {
                continue;
            }
            let Some(root) = self.file_path(gid) else {
                continue;
            };
            for ex in strs(g.get("exceptions")) {
                let Some(e) = self.obj(&ex) else { continue };
                if e.str("isa") == Some("PBXFileSystemSynchronizedBuildFileExceptionSet")
                    && e.str("target") == Some(target.id.as_str())
                {
                    for rel in strs(e.get("membershipExceptions")) {
                        classify(&root.join(&rel), &rel, info_plist, &mut out);
                    }
                }
            }
        }
        out
    }
}

fn quote_word(s: &str) -> String {
    if s.contains(char::is_whitespace) && !s.starts_with('"') {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

#[derive(Default, Debug)]
pub struct SyncFiles {
    pub sources: Vec<PathBuf>,
    pub resources: Vec<FileItem>,
    pub headers: Vec<PathBuf>,
    pub frameworks: Vec<PathBuf>,
}

/// Directory types Xcode treats as one file, never descending into them.
pub const BUNDLE_DIRS: &[&str] = &[
    "xcassets",
    "xcdatamodeld",
    "xcdatamodel",
    "bundle",
    "framework",
    "xcframework",
    "app",
    "appex",
    "scnassets",
    "rcproject",
    "realitycomposerpro",
    "mlpackage",
    "mlmodelc",
    "docc",
    "xcstickers",
    "storyboardc",
    "nib",
    "playground",
    "spriteatlas",
    "xcmappingmodel",
    "icon",
    "swiftpm",
];

fn collect_sync(
    root: &Path,
    dir: &Path,
    excluded: &BTreeSet<String>,
    info_plist: Option<&Path>,
    out: &mut SyncFiles,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = fsutil::file_name(&p);
        if name.starts_with('.') {
            continue;
        }
        let rel = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .to_string_lossy()
            .into_owned();
        if excluded.contains(&rel) {
            continue;
        }
        let ext = fsutil::ext(&p);
        if p.is_dir() && !BUNDLE_DIRS.contains(&ext.as_str()) {
            collect_sync(root, &p, excluded, info_plist, out);
            continue;
        }
        classify(&p, &rel, info_plist, out);
    }
}

fn classify(p: &Path, rel: &str, info_plist: Option<&Path>, out: &mut SyncFiles) {
    let ext = fsutil::ext(p);
    if info_plist.is_some_and(|ip| fsutil::normalize(ip) == fsutil::normalize(p)) {
        return;
    }
    let region = p
        .parent()
        .map(fsutil::file_name)
        .and_then(|n| n.strip_suffix(".lproj").map(str::to_string));
    match ext.as_str() {
        "swift" | "m" | "mm" | "c" | "cc" | "cpp" | "cxx" | "s" | "metal" | "intentdefinition" => {
            if ext == "metal" {
                out.resources.push(FileItem {
                    path: p.to_path_buf(),
                    region,
                    file_type: "sourcecode.metal".into(),
                    package_product: None,
                    attributes: Vec::new(),
                    compiler_flags: None,
                    built_product: false,
                    sdk_relative: false,
                });
            } else {
                out.sources.push(p.to_path_buf());
            }
        }
        "h" | "hpp" | "hh" | "pch" => out.headers.push(p.to_path_buf()),
        "framework" | "xcframework" | "a" | "dylib" | "tbd" => out.frameworks.push(p.to_path_buf()),
        "entitlements" | "xcconfig" | "xctestplan" | "docc" | "modulemap" | "xcfilelist"
        | "swiftpm" => {}
        _ if fsutil::file_name(p) == "Package.swift" => {}
        _ => {
            let _ = rel;
            out.resources.push(FileItem {
                path: p.to_path_buf(),
                region,
                file_type: String::new(),
                package_product: None,
                attributes: Vec::new(),
                compiler_flags: None,
                built_product: false,
                sdk_relative: false,
            })
        }
    }
}

// ---------------------------------------------------------------- schemes

#[derive(Clone, Debug)]
pub struct Scheme {
    pub name: String,
    pub path: PathBuf,
    /// (container .xcodeproj path, target blueprint id, target name) to build,
    /// in order; the launchable one is `launch`.
    pub build: Vec<(PathBuf, String, String)>,
    pub launch: Option<(PathBuf, String, String)>,
    pub launch_configuration: Option<String>,
    pub shared: bool,
}

pub fn schemes_in(container: &Path, base_for_refs: &Path) -> Vec<Scheme> {
    let mut out = Vec::new();
    let mut dirs = vec![(container.join("xcshareddata/xcschemes"), true)];
    if let Ok(users) = std::fs::read_dir(container.join("xcuserdata")) {
        for u in users.flatten() {
            dirs.push((u.path().join("xcschemes"), false));
        }
    }
    for (dir, shared) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| fsutil::ext(p) == "xcscheme")
            .collect();
        files.sort();
        for f in files {
            if let Some(s) = parse_scheme(&f, base_for_refs, shared)
                && !out.iter().any(|o: &Scheme| o.name == s.name)
            {
                out.push(s);
            }
        }
    }
    out
}

fn buildable(e: &xml::Element, base: &Path) -> Option<(PathBuf, String, String)> {
    let r = if e.name == "BuildableReference" {
        e
    } else {
        e.child("BuildableReference")?
    };
    let container = r.attr("ReferencedContainer")?.strip_prefix("container:")?;
    Some((
        fsutil::normalize(&base.join(container)),
        r.attr("BlueprintIdentifier")?.to_string(),
        r.attr("BlueprintName").unwrap_or("").to_string(),
    ))
}

fn parse_scheme(path: &Path, base: &Path, shared: bool) -> Option<Scheme> {
    let doc = xml::parse(&std::fs::read_to_string(path).ok()?).ok()?;
    let mut build = Vec::new();
    if let Some(entries) = doc
        .child("BuildAction")
        .and_then(|b| b.child("BuildActionEntries"))
    {
        for e in entries.children_named("BuildActionEntry") {
            if e.attr("buildForRunning") == Some("NO") {
                continue;
            }
            if let Some(b) = buildable(e, base) {
                build.push(b);
            }
        }
    }
    let launch_action = doc.child("LaunchAction");
    let launch = launch_action.and_then(|l| {
        l.child("BuildableProductRunnable")
            .or_else(|| l.child("MacroExpansion"))
            .and_then(|r| buildable(r, base))
    });
    Some(Scheme {
        name: fsutil::stem(path),
        path: path.to_path_buf(),
        build,
        launch,
        launch_configuration: launch_action
            .and_then(|l| l.attr("buildConfiguration").map(str::to_string)),
        shared,
    })
}

/// Projects referenced by a workspace's contents.xcworkspacedata (recursively
/// through groups), in file order.
pub fn workspace_projects(ws: &Path) -> Result<Vec<PathBuf>, ApiError> {
    let file = ws.join("contents.xcworkspacedata");
    let doc = xml::parse(&fsutil::read_text(&file)?)
        .map_err(|e| ApiError::invalid(format!("{}: {e}", file.display())))?;
    let base = ws.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut out = Vec::new();
    fn visit(e: &xml::Element, dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
        for c in &e.children {
            let loc = c.attr("location").unwrap_or("");
            let resolve = |loc: &str| -> Option<PathBuf> {
                let (kind, p) = loc.split_once(':')?;
                Some(match kind {
                    "group" => dir.join(p),
                    "container" => base.join(p),
                    "absolute" => PathBuf::from(p),
                    "self" => base.join(p),
                    _ => dir.join(p),
                })
            };
            match c.name.as_str() {
                "FileRef" => {
                    if let Some(p) = resolve(loc)
                        && fsutil::ext(&p) == "xcodeproj"
                    {
                        out.push(fsutil::normalize(&p));
                    }
                }
                "Group" => {
                    let d = resolve(loc).unwrap_or_else(|| dir.to_path_buf());
                    visit(c, &d, base, out);
                }
                _ => {}
            }
        }
    }
    visit(&doc, &base, &base, &mut out);
    Ok(out)
}

pub fn is_app(product_type: &str) -> bool {
    product_type == "com.apple.product-type.application"
        || product_type == "com.apple.product-type.application.on-demand-install-capable"
}
