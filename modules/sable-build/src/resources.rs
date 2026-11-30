//! Resource phase: copy files into the bundle and compile the ones Xcode
//! compiles — storyboards and xibs (our NIB compiler), asset catalogs
//! (sable-actool / AssetKit, merged into one Assets.car), string catalogs,
//! .strings/.stringsdict, Core Data models (not yet), Metal (not supported).
use crate::fsutil;
use crate::nib;
use crate::plistw::Plist;
use crate::strings;
use crate::xcode::FileItem;
use sabled::error::ApiError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Context<'a> {
    pub bundle: &'a Path,
    pub work: &'a Path,
    pub deployment_target: &'a str,
    pub module: &'a str,
    pub app_icon: Option<String>,
    pub accent_color: Option<String>,
    pub actool: Option<&'a Path>,
    pub development_region: &'a str,
    pub verbose: bool,
}

#[derive(Default)]
pub struct Outcome {
    pub partial_info_plist: Plist,
    pub warnings: Vec<String>,
    pub catalogs: Vec<PathBuf>,
}

fn dest_dir(c: &Context, item: &FileItem) -> PathBuf {
    match &item.region {
        Some(r) => c.bundle.join(format!("{r}.lproj")),
        None => c.bundle.to_path_buf(),
    }
}

pub fn process(c: &Context, items: &[FileItem]) -> Result<Outcome, ApiError> {
    let mut out = Outcome {
        partial_info_plist: Plist::dict(),
        ..Default::default()
    };
    let mut catalogs: Vec<PathBuf> = Vec::new();
    let mut seen: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for item in items {
        let src = &item.path;
        if !src.exists() {
            return Err(ApiError::new(
                422,
                "build_failed",
                format!("resource {} does not exist", src.display()),
            ));
        }
        let dir = dest_dir(c, item);
        let name = fsutil::file_name(src);
        let ext = fsutil::ext(src);
        match ext.as_str() {
            "xcassets" => catalogs.push(src.clone()),
            "storyboard" => {
                let target = dir.join(format!("{}.storyboardc", fsutil::stem(src)));
                if c.verbose {
                    eprintln!("  storyboard {} -> {}", src.display(), target.display());
                }
                nib::compile_storyboard(src, &target, c.module)
                    .map_err(|e| ApiError::new(422, "build_failed", format!("{}: {e}", src.display())))?;
            }
            "xib" => {
                let target = dir.join(format!("{}.nib", fsutil::stem(src)));
                if c.verbose {
                    eprintln!("  xib {} -> {}", src.display(), target.display());
                }
                nib::compile_xib(src, &target, c.module)
                    .map_err(|e| ApiError::new(422, "build_failed", format!("{}: {e}", src.display())))?;
            }
            "xcstrings" => {
                let made = strings::compile_catalog(src, c.bundle, c.development_region)?;
                if c.verbose {
                    eprintln!("  string catalog {} -> {} files", src.display(), made);
                }
            }
            "strings" | "stringsdict" => {
                fsutil::write_if_changed(&dir.join(&name), fsutil::read(src)?)?;
            }
            "metal" => out.warnings.push(format!(
                "{}: Metal shaders are not compiled (no open Metal compiler); default.metallib is not produced",
                src.display()
            )),
            "xcdatamodeld" | "xcdatamodel" => out.warnings.push(format!(
                "{}: Core Data models are not compiled yet (momc); the .momd is missing",
                src.display()
            )),
            "mlmodel" | "mlpackage" => out.warnings.push(format!(
                "{}: Core ML models are not compiled (coremlc is Apple-only)",
                src.display()
            )),
            "intentdefinition" | "rcproject" | "realitycomposerpro" | "xcstickers" => out
                .warnings
                .push(format!("{}: this resource type is not supported yet; skipped", src.display())),
            "plist" if name == "Info.plist" => {}
            _ => {
                let target = dir.join(&name);
                if let Some(prev) = seen.get(&target) {
                    if prev != src {
                        out.warnings.push(format!(
                            "{} and {} both copy to {}; the later one wins",
                            prev.display(),
                            src.display(),
                            target.display()
                        ));
                    }
                }
                seen.insert(target.clone(), src.clone());
                fsutil::copy_tree(src, &target, &|rel| fsutil::file_name(rel) == ".DS_Store")?;
            }
        }
    }
    if !catalogs.is_empty() {
        compile_catalogs(c, &catalogs, &mut out)?;
        out.catalogs = catalogs;
    }
    Ok(out)
}

/// Merge every catalog into one directory (Xcode compiles all of a target's
/// catalogs into a single Assets.car) and run sable-actool on it.
fn compile_catalogs(c: &Context, catalogs: &[PathBuf], out: &mut Outcome) -> Result<(), ApiError> {
    let merged = c.work.join("Assets.merged.xcassets");
    fsutil::remove(&merged)?;
    fsutil::mkdirs(&merged)?;
    fsutil::write(
        &merged.join("Contents.json"),
        "{\"info\":{\"author\":\"xcode\",\"version\":1}}",
    )?;
    let mut has_content = false;
    for cat in catalogs {
        for e in std::fs::read_dir(cat).map_err(fsutil::io(cat))?.flatten() {
            let p = e.path();
            let n = fsutil::file_name(&p);
            if n == "Contents.json" || n.starts_with('.') {
                continue;
            }
            // Only the chosen app icon set is compiled, as actool --app-icon does.
            if fsutil::ext(&p) == "appiconset" {
                match &c.app_icon {
                    Some(icon) if *icon == fsutil::stem(&p) => {}
                    _ => continue,
                }
            }
            let target = merged.join(&n);
            if target.exists() {
                out.warnings.push(format!("asset {n} is defined in more than one catalog; using {}", cat.display()));
                fsutil::remove(&target)?;
            }
            std::os::unix::fs::symlink(&p, &target).map_err(fsutil::io(&target))?;
            has_content |= catalog_has_content(&p);
        }
    }
    if let Some(accent) = &c.accent_color {
        if catalog_has_named(catalogs, accent, "colorset") {
            out.partial_info_plist.insert("NSAccentColorName", accent.as_str().into());
        }
    }
    if !has_content {
        // actool writes no Assets.car for catalogs whose sets have no images or colours.
        return Ok(());
    }
    let Some(actool) = c.actool else {
        out.warnings.push(
            "asset catalogs were not compiled: sable-actool is not installed (use the sable-build image or set SABLE_BUILD_TOOLS)"
                .into(),
        );
        return Ok(());
    };
    let plist_json = c.work.join("assetcatalog_generated_info.json");
    let carout = c.work.join("actool-out");
    fsutil::remove(&carout)?;
    crate::fsutil::Tool::new(actool, "asset catalog compiler (sable-actool)")
        .arg(&merged)
        .arg("--output")
        .arg(&carout)
        .arg("--deployment-target")
        .arg(c.deployment_target)
        .arg("--plist-json")
        .arg(&plist_json)
        .run(c.verbose)?;
    for e in std::fs::read_dir(&carout).map_err(fsutil::io(&carout))?.flatten() {
        let p = e.path();
        std::fs::copy(&p, c.bundle.join(fsutil::file_name(&p))).map_err(fsutil::io(&p))?;
    }
    if let Ok(text) = std::fs::read_to_string(&plist_json) {
        if let Ok(j) = sabled::json::Json::parse(&text) {
            crate::infoplist::merge(&mut out.partial_info_plist, &Plist::from_json(&j));
        }
    }
    Ok(())
}

fn catalog_has_named(catalogs: &[PathBuf], name: &str, kind: &str) -> bool {
    catalogs.iter().any(|c| {
        fsutil::walk_files(c)
            .iter()
            .any(|f| f.parent().is_some_and(|d| fsutil::file_name(d) == format!("{name}.{kind}")))
    })
}

/// Does a set (or a folder of sets) contain an image file or a colour value?
fn catalog_has_content(p: &Path) -> bool {
    fsutil::walk_files(p).iter().any(|f| {
        let e = fsutil::ext(f);
        if matches!(e.as_str(), "png" | "jpg" | "jpeg" | "pdf" | "svg" | "heic") {
            return true;
        }
        if fsutil::file_name(f) == "Contents.json" {
            if let Ok(t) = std::fs::read_to_string(f) {
                return t.contains("\"color\"") || t.contains("\"filename\"");
            }
        }
        false
    })
}

/// Swift source for asset symbols (ASSETCATALOG_COMPILER_GENERATE_SWIFT_ASSET_SYMBOL_EXTENSIONS),
/// matching Xcode's GeneratedAssetSymbols.swift for colour and image sets.
pub fn asset_symbols(catalogs: &[PathBuf], swift_package: bool) -> String {
    let mut colors: Vec<String> = Vec::new();
    let mut images: Vec<String> = Vec::new();
    for c in catalogs {
        collect_sets(c, c, "", &mut colors, &mut images);
    }
    colors.sort();
    colors.dedup();
    images.sort();
    images.dedup();
    let color_syms: Vec<(String, String)> = colors.iter().map(|n| (symbol_name(n, "Color"), n.clone())).collect();
    let image_syms: Vec<(String, String)> = images.iter().map(|n| (symbol_name(n, "Image"), n.clone())).collect();
    let mut s = String::from(
        "import Foundation\n#if canImport(UIKit)\nimport UIKit\n#endif\n#if canImport(SwiftUI)\nimport SwiftUI\n#endif\n#if canImport(DeveloperToolsSupport)\nimport DeveloperToolsSupport\n#endif\n\n",
    );
    if swift_package {
        s.push_str("private let resourceBundle = Foundation.Bundle.module\n\n");
    } else {
        s.push_str("private class ResourceBundleClass {}\nprivate let resourceBundle = Foundation.Bundle(for: ResourceBundleClass.self)\n\n");
    }
    s.push_str("// MARK: - Color Symbols -\n\n@available(iOS 17.0, macOS 14.0, tvOS 17.0, watchOS 10.0, *)\nextension DeveloperToolsSupport.ColorResource {\n");
    for (sym, name) in &color_syms {
        s.push_str(&format!(
            "\n    /// The \"{name}\" asset catalog color resource.\n    static let {sym} = DeveloperToolsSupport.ColorResource(name: \"{name}\", bundle: resourceBundle)\n"
        ));
    }
    s.push_str("\n}\n\n// MARK: - Image Symbols -\n\n@available(iOS 17.0, macOS 14.0, tvOS 17.0, watchOS 10.0, *)\nextension DeveloperToolsSupport.ImageResource {\n");
    for (sym, name) in &image_syms {
        s.push_str(&format!(
            "\n    /// The \"{name}\" asset catalog image resource.\n    static let {sym} = DeveloperToolsSupport.ImageResource(name: \"{name}\", bundle: resourceBundle)\n"
        ));
    }
    s.push_str("\n}\n\n// MARK: - Color Symbol Extensions -\n\n#if canImport(UIKit)\n@available(iOS 17.0, tvOS 17.0, *)\n@available(watchOS, unavailable)\nextension UIKit.UIColor {\n");
    for (sym, _) in &color_syms {
        s.push_str(&format!(
            "\n    /// The \"{sym}\" asset catalog color.\n    static var {sym}: UIKit.UIColor {{\n#if !os(watchOS)\n        .init(resource: .{sym})\n#else\n        .init()\n#endif\n    }}\n"
        ));
    }
    s.push_str("\n}\n#endif\n\n#if canImport(SwiftUI)\n@available(iOS 17.0, macOS 14.0, tvOS 17.0, watchOS 10.0, *)\nextension SwiftUI.Color {\n");
    for (sym, _) in &color_syms {
        s.push_str(&format!(
            "\n    /// The \"{sym}\" asset catalog color.\n    static var {sym}: SwiftUI.Color {{ .init(.{sym}) }}\n"
        ));
    }
    s.push_str("\n}\n\n@available(iOS 17.0, macOS 14.0, tvOS 17.0, watchOS 10.0, *)\nextension SwiftUI.ShapeStyle where Self == SwiftUI.Color {\n");
    for (sym, _) in &color_syms {
        s.push_str(&format!(
            "\n    /// The \"{sym}\" asset catalog color.\n    static var {sym}: SwiftUI.Color {{ .init(.{sym}) }}\n"
        ));
    }
    s.push_str("\n}\n#endif\n\n// MARK: - Image Symbol Extensions -\n\n#if canImport(UIKit)\n@available(iOS 17.0, tvOS 17.0, *)\n@available(watchOS, unavailable)\nextension UIKit.UIImage {\n");
    for (sym, _) in &image_syms {
        s.push_str(&format!(
            "\n    /// The \"{sym}\" asset catalog image.\n    static var {sym}: UIKit.UIImage {{\n#if !os(watchOS)\n        .init(resource: .{sym})\n#else\n        .init()\n#endif\n    }}\n"
        ));
    }
    s.push_str("\n}\n#endif\n");
    s
}

fn collect_sets(root: &Path, dir: &Path, ns: &str, colors: &mut Vec<String>, images: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let stem = fsutil::stem(&p);
        match fsutil::ext(&p).as_str() {
            "colorset" => colors.push(format!("{ns}{stem}")),
            "imageset" => images.push(format!("{ns}{stem}")),
            "" => {
                // A folder; "provides namespace" prefixes its sets' names.
                let provides = std::fs::read_to_string(p.join("Contents.json"))
                    .map(|t| t.contains("\"provides-namespace\"") && t.contains("true"))
                    .unwrap_or(false);
                let sub = if provides { format!("{ns}{stem}/") } else { ns.to_string() };
                collect_sets(root, &p, &sub, colors, images);
            }
            _ => {}
        }
    }
}

/// Xcode's asset symbol naming: words split on non-alphanumerics and case
/// changes, lower camel case, a trailing "Color"/"Image" dropped, digits
/// prefixed with `_`.
pub fn symbol_name(name: &str, suffix: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = base.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let boundary = ch.is_uppercase()
            && !cur.is_empty()
            && (cur.chars().last().is_some_and(|c| c.is_lowercase() || c.is_ascii_digit())
                || chars.get(i + 1).is_some_and(|n| n.is_lowercase()));
        if boundary {
            words.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    if words.len() > 1 && words.last().is_some_and(|w| w.eq_ignore_ascii_case(suffix)) {
        words.pop();
    }
    let mut s = String::new();
    for (i, w) in words.iter().enumerate() {
        if i == 0 {
            s.push_str(&w.to_lowercase());
        } else {
            let mut c = w.chars();
            if let Some(f) = c.next() {
                s.extend(f.to_uppercase());
                s.push_str(&c.as_str().to_lowercase());
            }
        }
    }
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    if s.is_empty() {
        s = "_".into();
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn symbol_names() {
        use super::symbol_name;
        assert_eq!(symbol_name("AccentColor", "Color"), "accent");
        assert_eq!(symbol_name("brand-primary", "Color"), "brandPrimary");
        assert_eq!(symbol_name("HeroImage", "Image"), "hero");
        assert_eq!(symbol_name("3dLogo", "Image"), "_3dLogo");
    }
}
