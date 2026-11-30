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

#[cfg(test)]
mod tests {
    use super::*;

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
