//! Xcode's resource rules for Swift packages.
//!
//! Xcode's build treats string catalogs, asset catalogs, storyboards, xibs and
//! Core Data models inside a package target as resources even when the
//! manifest does not declare them, and generates classes for Core Data models
//! with codegen on. `swift build` (on macOS too) does neither, so packages
//! that rely on it (Mastodon's, Wikipedia's, Automattic's Tracks) build only in
//! Xcode: no resource bundle, no `Bundle.module`, no generated classes.
//!
//! sable applies the rule itself, without touching anyone's sources:
//!
//! - every package in the graph is read with `swift package dump-package`, and
//!   each regular target's undeclared Xcode resources are found;
//! - the manifest gets a few lines appended that add them as `.copy`
//!   resources (`Target.resources` is mutable in a manifest); sable compiles
//!   them inside the package's resource bundle afterwards, as it does for
//!   declared ones (catalogs, Interface Builder files, string catalogs and
//!   Core Data models);
//! - Core Data models with codegen get their classes generated into the target
//!   (as Xcode generates them for an app target);
//! - local packages are mirrored under the build
//!   directory, at the same relative positions so `../Package` dependencies
//!   still resolve, and only the mirror changes; remote checkouts are SwiftPM's
//!   own copies and change in place.
use crate::fsutil;
use sabled::error::ApiError;
use sabled::json::Json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SENTINEL: &str =
    "// --- sable build: resources Xcode's build takes without a declaration ---";
const GENERATED_DIR: &str = "SableGenerated";

/// A target's undeclared Xcode resources (paths relative to the target's folder).
struct Found {
    target: String,
    dir: PathBuf,
    resources: Vec<String>,
    models: Vec<PathBuf>,
}

/// `swift package dump-package` for `dir`, cached by the manifest's contents.
fn dump(swift: &Path, dir: &Path, cache: &Path) -> Option<Json> {
    let manifest = std::fs::read(dir.join("Package.swift")).ok()?;
    let key = crate::sha::hex(&crate::sha::sha256(
        &[dir.display().to_string().as_bytes(), &manifest].concat(),
    ));
    let cached = cache.join(format!("{}.json", &key[..16]));
    if let Ok(t) = std::fs::read_to_string(&cached)
        && let Ok(j) = Json::parse(&t)
    {
        return Some(j);
    }
    let out = std::process::Command::new(swift)
        .args(["package", "--package-path"])
        .arg(dir)
        .arg("dump-package")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let j = Json::parse(&text).ok()?;
    let _ = fsutil::mkdirs(cache);
    let _ = std::fs::write(&cached, &text);
    Some(j)
}

/// Local packages a package depends on by path.
fn path_dependencies(j: &Json) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in j
        .get("dependencies")
        .map(|d| d.as_array().to_vec())
        .unwrap_or_default()
    {
        if let Some(fs) = d.get("fileSystem") {
            for e in fs.as_array() {
                if let Some(p) = e.str("path") {
                    out.push(PathBuf::from(p));
                }
            }
        }
    }
    out
}

/// Xcode resource types and whether a folder of that type is one item.
fn xcode_resource(p: &Path, is_dir: bool) -> bool {
    let e = fsutil::ext(p);
    if is_dir {
        matches!(e.as_str(), "xcassets" | "xcdatamodeld" | "xcdatamodel")
    } else {
        matches!(e.as_str(), "xcstrings" | "storyboard" | "xib")
    }
}

/// Undeclared Xcode resources of each regular target of the package at `dir`.
fn undeclared(dir: &Path, j: &Json) -> Vec<Found> {
    let mut out = Vec::new();
    for t in j
        .get("targets")
        .map(|t| t.as_array().to_vec())
        .unwrap_or_default()
    {
        if !matches!(t.str("type"), Some("regular" | "executable")) {
            continue;
        }
        let Some(name) = t.str("name") else { continue };
        let tdir = match t.str("path") {
            Some(p) => dir.join(p),
            None => dir.join("Sources").join(name),
        };
        let declared: Vec<(PathBuf, bool)> = t
            .get("resources")
            .map(|r| r.as_array().to_vec())
            .unwrap_or_default()
            .iter()
            .filter_map(|r| {
                Some((
                    tdir.join(r.str("path")?),
                    r.get("rule")?.get("copy").is_some(),
                ))
            })
            .collect();
        let excluded: Vec<PathBuf> = t
            .get("exclude")
            .map(|r| r.as_array().to_vec())
            .unwrap_or_default()
            .iter()
            .filter_map(|r| r.as_str().map(|p| tdir.join(p)))
            .collect();
        let mut found = Found {
            target: name.to_string(),
            dir: tdir.clone(),
            resources: Vec::new(),
            models: Vec::new(),
        };
        let mut stack = vec![tdir.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            entries.sort();
            for p in entries {
                let name = fsutil::file_name(&p);
                if name.starts_with('.')
                    || name == GENERATED_DIR
                    || excluded.iter().any(|d| p.starts_with(d))
                {
                    continue;
                }
                let is_dir = p.is_dir();
                if xcode_resource(&p, is_dir) {
                    let declaration = declared.iter().find(|(d, _)| p.starts_with(d));
                    if declaration.is_none()
                        && let Ok(rel) = p.strip_prefix(&tdir)
                    {
                        found.resources.push(rel.display().to_string());
                    }
                    // Xcode also generates classes for models inside .process directories.
                    // .copy keeps its contents opaque.
                    if matches!(fsutil::ext(&p).as_str(), "xcdatamodeld" | "xcdatamodel")
                        && !declaration.is_some_and(|(_, copy)| *copy)
                    {
                        found.models.push(p);
                    }
                } else if is_dir && !p.join("Package.swift").is_file() {
                    stack.push(p);
                }
            }
        }
        if !found.resources.is_empty() || !found.models.is_empty() {
            out.push(found);
        }
    }
    out
}

/// The lines appended to a manifest.
fn snippet(found: &[Found]) -> String {
    let mut s =
        format!("\n\n{SENTINEL}\nfor target in package.targets {{\n    switch target.name {{\n");
    for f in found.iter().filter(|f| !f.resources.is_empty()) {
        let list = f
            .resources
            .iter()
            .map(|r| format!(".copy({})", crate::spm::swift_string(r)))
            .collect::<Vec<_>>()
            .join(", ");
        s.push_str(&format!(
            "    case {}:\n        target.resources = (target.resources ?? []) + [{list}]\n",
            crate::spm::swift_string(&f.target)
        ));
    }
    s.push_str("    default:\n        break\n    }\n}\n");
    s
}

/// Generated Core Data classes for the target's models with codegen on.
fn generate_models(f: &Found, into_target: &Path) -> Result<(), ApiError> {
    let out = into_target.join(GENERATED_DIR);
    if f.models.is_empty() {
        return fsutil::remove(&out);
    }
    for m in &f.models {
        crate::coredata::generate(m, &out.join(fsutil::stem(m)))?;
    }
    Ok(())
}

/// The manifest text with sable's lines (an earlier copy of them replaced).
fn patched_manifest(original: &str, found: &[Found]) -> Option<String> {
    let base = original
        .split(SENTINEL)
        .next()
        .unwrap_or(original)
        .trim_end();
    if found.iter().all(|f| f.resources.is_empty()) {
        return Some(original.to_string());
    }
    // The appended loop names the manifest's `package` constant.
    if !base.contains("let package") && !base.contains("var package") {
        return None;
    }
    Some(format!("{base}{}", snippet(found)))
}

/// SwiftPM copies resource symlinks verbatim into the .app. Keep ordinary
/// files ordinary in the mirror so bundles are portable outside the build host.
fn mirror(src: &Path, dst: &Path, derived: &Path) -> Result<(), ApiError> {
    fsutil::mkdirs(dst)?;
    let mut want: BTreeSet<String> = BTreeSet::new();
    for e in std::fs::read_dir(src).map_err(fsutil::io(src))?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name == ".build" || name == ".git" || name == ".swiftpm" || e.path() == derived {
            continue;
        }
        want.insert(name.clone());
        let (s, d) = (e.path(), dst.join(&name));
        if name == "Package.swift" {
            continue;
        }
        let meta = e.metadata().map_err(fsutil::io(&s))?;
        if meta.is_symlink() {
            let link = std::fs::read_link(&s).map_err(fsutil::io(&s))?;
            if std::fs::read_link(&d).ok().as_ref() != Some(&link) {
                fsutil::remove(&d)?;
                std::os::unix::fs::symlink(link, &d).map_err(fsutil::io(&d))?;
            }
        } else if meta.is_dir() {
            if d.is_symlink() || d.is_file() {
                fsutil::remove(&d)?;
            }
            mirror(&s, &d, derived)?;
        } else if meta.is_file() {
            let modified = meta.modified().map_err(fsutil::io(&s))?;
            if std::fs::symlink_metadata(&d).is_ok_and(|m| {
                m.is_file()
                    && m.len() == meta.len()
                    && m.modified().ok() == Some(modified)
                    && m.permissions() == meta.permissions()
            }) {
                continue;
            }
            fsutil::remove(&d)?;
            std::fs::copy(&s, &d).map_err(fsutil::io(&d))?;
            std::fs::File::open(&d)
                .and_then(|f| f.set_modified(modified))
                .map_err(fsutil::io(&d))?;
        }
    }
    // Entries gone from the source (and not sable's own) leave the mirror too.
    if let Ok(rd) = std::fs::read_dir(dst) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !want.contains(&name) && name != GENERATED_DIR {
                fsutil::remove(&e.path())?;
            }
        }
    }
    Ok(())
}

/// Apply Xcode's resource rules to the package graph. `locals` are the local
/// packages the build depends on; `checkouts` the resolved remote packages.
/// Returns, for each local package that needed it, the mirror to use instead.
pub fn apply(
    swift: &Path,
    derived: &Path,
    locals: &[PathBuf],
    checkouts: &[PathBuf],
    warnings: &mut Vec<String>,
) -> Result<BTreeMap<PathBuf, PathBuf>, ApiError> {
    let cache = derived.join("SourcePackages/manifests");
    // Every local package reachable by path.
    let mut all_locals: Vec<PathBuf> = Vec::new();
    let mut queue: Vec<PathBuf> = locals.to_vec();
    let mut dumps: BTreeMap<PathBuf, Json> = BTreeMap::new();
    while let Some(d) = queue.pop() {
        let d = std::fs::canonicalize(&d).unwrap_or(d);
        if all_locals.contains(&d) {
            continue;
        }
        all_locals.push(d.clone());
        if let Some(j) = dump(swift, &d, &cache) {
            queue.extend(path_dependencies(&j));
            dumps.insert(d, j);
        }
    }
    // Remote checkouts: changed in place.
    for c in checkouts {
        let manifest = c.join("Package.swift");
        if !manifest.is_file() {
            continue;
        }
        let previous = fsutil::read_text(&manifest)?;
        if let Some((base, _)) = previous.split_once(SENTINEL) {
            fsutil::write_if_changed(&manifest, base.trim_end().to_string() + "\n")?;
        }
        let Some(j) = dump(swift, c, &cache) else {
            continue;
        };
        let found = undeclared(c, &j);
        if found.is_empty() {
            continue;
        }
        let original = fsutil::read_text(&manifest)?;
        match patched_manifest(&original, &found) {
            Some(text) => {
                fsutil::write_if_changed(&manifest, text)?;
                for f in &found {
                    generate_models(f, &f.dir)?;
                }
            }
            None => warnings.push(format!(
                "{}: resources Xcode would bundle without a declaration were not added (the manifest has no `package` constant)",
                c.display()
            )),
        }
    }
    // Local packages: mirrored, all of them together, if any needs it.
    let needs: BTreeMap<PathBuf, Vec<Found>> = all_locals
        .iter()
        .filter_map(|d| {
            let f = undeclared(d, dumps.get(d)?);
            (!f.is_empty()).then(|| (d.clone(), f))
        })
        .collect();
    let mut map = BTreeMap::new();
    if needs.is_empty() {
        return Ok(map);
    }
    let overlay = derived.join("SourcePackages/overlay");
    // Keep relative dependencies (including siblings of a standalone package)
    // at the same paths relative to one another. Preserve each package's basename.
    let derived = std::fs::canonicalize(derived).map_err(fsutil::io(derived))?;
    for d in &all_locals {
        let rel = d.strip_prefix("/").map_err(|_| {
            ApiError::invalid(format!("package path is not absolute: {}", d.display()))
        })?;
        let m = overlay.join(rel);
        mirror(d, &m, &derived)?;
        let original = fsutil::read_text(&d.join("Package.swift"))?;
        let text = match needs.get(d) {
            Some(found) => match patched_manifest(&original, found) {
                Some(t) => {
                    for f in found {
                        let rel_t = f.dir.strip_prefix(d).unwrap_or(&f.dir);
                        generate_models(f, &m.join(rel_t))?;
                    }
                    t
                }
                None => {
                    warnings.push(format!(
                        "{}: resources Xcode would bundle without a declaration were not added (the manifest has no `package` constant)",
                        d.display()
                    ));
                    original
                }
            },
            None => original,
        };
        fsutil::write_if_changed(&m.join("Package.swift"), text)?;
        map.insert(d.clone(), m);
    }
    Ok(map)
}

/// SwiftPM preserves the text of resource symlinks while moving them into a
/// bundle. Keep links that still work there. For relocated files, use SwiftPM's
/// copy command to recover the source, including for entries in a copied folder.
pub fn stage_bundle(
    bundle: &Path,
    dest: &Path,
    scratch: &Path,
    root_package: Option<&Path>,
) -> Result<(), ApiError> {
    if !bundle
        .symlink_metadata()
        .map_err(fsutil::io(bundle))?
        .is_dir()
    {
        return Err(ApiError::invalid(format!(
            "{}: expected a resource bundle directory",
            bundle.display()
        )));
    }
    fsutil::remove(dest)?;
    fsutil::copy_tree(bundle, dest, &|_| false)?;
    let staged = dest.canonicalize().map_err(fsutil::io(dest))?;
    let mut relocated = Vec::new();
    let mut retained = Vec::new();
    for link in fsutil::walk_files(&staged)
        .into_iter()
        .filter(|p| p.is_symlink())
    {
        let target = std::fs::read_link(&link).map_err(fsutil::io(&link))?;
        let parent = link.parent().unwrap();
        // A relative link may point to another link that we will repair below.
        let rel = parent.strip_prefix(&staged).unwrap().join(&target);
        if !target.is_absolute()
            && rel
                .components()
                .try_fold(0usize, |n, c| match c {
                    std::path::Component::ParentDir => n.checked_sub(1),
                    std::path::Component::Normal(_) => Some(n + 1),
                    _ => Some(n),
                })
                .is_some()
            && parent.join(&target).symlink_metadata().is_ok()
        {
            retained.push(link);
        } else {
            relocated.push(link);
        }
    }
    if !relocated.is_empty() {
        let plan = read_json(&bundle.parent().unwrap().join("description.json"))?;
        let mut packages = resolved_package_roots(scratch)?;
        packages.extend(root_package.map(Path::to_owned));
        for link in relocated {
            let output = bundle.join(link.strip_prefix(&staged).unwrap());
            let source = copy_source(&plan, &output, bundle).ok_or_else(|| {
                ApiError::invalid(format!(
                    "{}: no SwiftPM copy input for relocated resource link",
                    output.display()
                ))
            })?;
            let Some(package) = packages
                .iter()
                .filter(|p| source.starts_with(p))
                .max_by_key(|p| p.components().count())
            else {
                return Err(ApiError::invalid(format!(
                    "{}: copy input {} is outside the resolved packages",
                    output.display(),
                    source.display()
                )));
            };
            let file = source.canonicalize().map_err(|e| {
                ApiError::invalid(format!(
                    "cannot resolve package resource {}: {e}",
                    source.display()
                ))
            })?;
            let root = package.canonicalize().map_err(fsutil::io(package))?;
            if !file.starts_with(root) || !file.is_file() {
                return Err(ApiError::invalid(format!(
                    "{}: resource link must resolve to a file in {} (resolved to {})",
                    source.display(),
                    package.display(),
                    file.display()
                )));
            }
            fsutil::remove(&link)?;
            std::fs::copy(&file, &link).map_err(fsutil::io(&source))?;
        }
    }
    for link in retained {
        let target = link.canonicalize().map_err(|e| {
            ApiError::invalid(format!(
                "cannot resolve bundled resource link {}: {e}",
                link.display()
            ))
        })?;
        if !target.starts_with(&staged) || link.starts_with(&target) {
            return Err(ApiError::invalid(format!(
                "{}: resource link escapes its bundle or links to an ancestor",
                link.display()
            )));
        }
    }
    Ok(())
}

/// Roots recorded by SwiftPM, independent of a resource's own symlink target.
fn resolved_package_roots(scratch: &Path) -> Result<Vec<PathBuf>, ApiError> {
    let path = scratch.join("workspace-state.json");
    if !path.try_exists().map_err(fsutil::io(&path))? {
        // A standalone package can have resources and no dependencies.
        return Ok(Vec::new());
    }
    let state = read_json(&path)?;
    let mut packages = Vec::new();
    for dep in state
        .get("object")
        .and_then(|o| o.get("dependencies"))
        .map(Json::as_array)
        .unwrap_or_default()
    {
        let Some(state) = dep.get("state") else {
            continue;
        };
        let root = match state.str("name") {
            Some("sourceControlCheckout") => dep
                .str("subpath")
                .map(|p| scratch.join("checkouts").join(p)),
            Some("fileSystem") => state.str("path").map(PathBuf::from),
            _ => None,
        };
        packages.extend(root);
    }
    Ok(packages)
}

fn read_json(path: &Path) -> Result<Json, ApiError> {
    Json::parse(&fsutil::read_text(path)?)
        .map_err(|e| ApiError::invalid(format!("{}: {e}", path.display())))
}

fn copy_source(plan: &Json, output: &Path, bundle: &Path) -> Option<PathBuf> {
    let commands = plan.get("copyCommands")?;
    for path in output.ancestors().take_while(|p| p.starts_with(bundle)) {
        if let Some(command) = commands.get(path.to_str()?) {
            let [input] = command.get("inputs")?.as_array() else {
                return None;
            };
            let source = PathBuf::from(input.str("name")?);
            let suffix = output.strip_prefix(path).ok()?;
            return Some(if suffix.as_os_str().is_empty() {
                source
            } else {
                source.join(suffix)
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_relocated_package_links_from_swiftpm_copy_inputs() {
        use std::os::unix::fs::symlink;
        let tmp = std::env::temp_dir().join(format!("sable-package-links-{}", std::process::id()));
        let scratch = tmp.join("swiftpm");
        let package = scratch.join("checkouts/Example");
        let resources = package.join("Sources/Resources");
        let bundle = scratch.join("debug/Example.bundle");
        let dest = tmp.join("staged/Example.bundle");
        let file = "PrivacyInfo.xcprivacy";
        fsutil::write(&package.join("Shared").join(file), "original").unwrap();
        fsutil::mkdirs(&resources).unwrap();
        symlink("../../Shared/PrivacyInfo.xcprivacy", resources.join(file)).unwrap();
        fsutil::mkdirs(&bundle).unwrap();
        symlink("../../Shared/PrivacyInfo.xcprivacy", bundle.join(file)).unwrap();
        // A second alias points to the relocated file. Preserve that valid layout.
        symlink(file, bundle.join("Alias")).unwrap();
        let copied = resources.join("Tree");
        fsutil::write(&copied.join("A/data"), "data").unwrap();
        symlink("A", copied.join("Current")).unwrap();
        symlink(
            "../../../Shared/PrivacyInfo.xcprivacy",
            copied.join("Shared"),
        )
        .unwrap();
        fsutil::copy_tree(&copied, &bundle.join("Tree"), &|_| false).unwrap();
        let mut commands = Json::obj();
        for (output, input) in [
            (bundle.join(file), resources.join(file)),
            (bundle.join("Tree"), copied),
        ] {
            let command = Json::obj().set(
                "inputs",
                vec![Json::obj().set("name", input.to_str().unwrap())],
            );
            commands = commands.set(output.to_str().unwrap(), command);
        }
        fsutil::write(
            &scratch.join("debug/description.json"),
            Json::obj().set("copyCommands", commands).pretty(),
        )
        .unwrap();
        fsutil::write(&scratch.join("workspace-state.json"),
            r#"{"object":{"dependencies":[{"subpath":"Example","state":{"name":"sourceControlCheckout"}}]}}"#).unwrap();
        // Start with a product left behind by the old staging rule.
        fsutil::copy_tree(&bundle, &dest, &|_| false).unwrap();
        for text in ["original", "updated"] {
            fsutil::write(&package.join("Shared").join(file), text).unwrap();
            stage_bundle(&bundle, &dest, &scratch, None).unwrap();
            assert!(dest.join(file).symlink_metadata().unwrap().is_file());
            assert!(dest.join("Alias").is_symlink());
            assert_eq!(fsutil::read_text(&dest.join("Alias")).unwrap(), text);
            assert_eq!(fsutil::read_text(&dest.join("Tree/Shared")).unwrap(), text);
            assert!(dest.join("Tree/Current").is_symlink());
            assert_eq!(
                fsutil::read_text(&dest.join("Tree/Current/data")).unwrap(),
                "data"
            );
        }
        // A relocated link cannot select files outside its own package, even
        // when another package or a file on the host happens to have that name.
        let source = resources.join(file);
        let outside = tmp.join(file);
        fsutil::write(&outside, "outside").unwrap();
        for target in [&outside, &resources.join("missing"), &source] {
            fsutil::remove(&source).unwrap();
            symlink(target, &source).unwrap();
            assert!(stage_bundle(&bundle, &dest, &scratch, None).is_err());
        }
        assert_eq!(fsutil::read_text(&outside).unwrap(), "outside");
        fsutil::remove(&tmp).unwrap();
    }

    #[test]
    fn finds_undeclared_xcode_resources_and_patches_the_manifest() {
        let dir = std::env::temp_dir().join(format!("sable-pkgres-{}", std::process::id()));
        let t = dir.join("Sources/L");
        for d in [
            "Res/Assets.xcassets/A.colorset",
            "Declared/Processed.xcdatamodel",
            "Copied/Copied.xcdatamodel",
            "Ignored/Ignored.xcdatamodel",
            "Model.xcdatamodeld/M.xcdatamodel",
        ] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        for f in [
            "L.swift",
            "Res/Localizable.xcstrings",
            "Declared/Other.xcstrings",
            "Main.storyboard",
        ] {
            std::fs::write(t.join(f), "x").unwrap();
        }
        let j = Json::parse(
            r#"{"targets":[{"name":"L","type":"regular","exclude":["Ignored"],"resources":[{"rule":{"process":{}},"path":"Declared"},{"rule":{"copy":{}},"path":"Copied"}]},
                {"name":"LTests","type":"test"}]}"#,
        )
        .unwrap();
        let found = undeclared(&dir, &j);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].resources,
            [
                "Main.storyboard",
                "Model.xcdatamodeld",
                "Res/Assets.xcassets",
                "Res/Localizable.xcstrings"
            ]
        );
        assert_eq!(
            found[0].models,
            [
                t.join("Model.xcdatamodeld"),
                t.join("Declared/Processed.xcdatamodel")
            ]
        );
        let text = patched_manifest(
            "import PackageDescription\nlet package = Package(name: \"L\")\n",
            &found,
        )
        .unwrap();
        assert!(
            text.contains(".copy(\"Res/Localizable.xcstrings\")") && text.contains("case \"L\":")
        );
        // Patching again replaces sable's lines instead of appending twice.
        let again = patched_manifest(&text, &found).unwrap();
        assert_eq!(again.matches(SENTINEL).count(), 1);
        assert!(patched_manifest("let p = Package(name: \"L\")", &found).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
