//! Resource phase: copy files into the bundle and compile the ones Xcode
//! compiles — storyboards and xibs (our NIB compiler), asset catalogs
//! (sable-actool / AssetKit, merged into one Assets.car), string catalogs,
//! .strings/.stringsdict, Core Data models (not yet), Metal (not supported).
use crate::fsutil::{self, Tool};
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
                if fsutil::newest_mtime(&target).zip(fsutil::newest_mtime(src)).is_some_and(|(o, i)| o > i) {
                    continue;
                }
                nib::compile_storyboard(src, &target, c.module)
                    .map_err(|e| ApiError::new(422, "build_failed", format!("{}: {e}", src.display())))?;
            }
            "xib" => {
                let target = dir.join(format!("{}.nib", fsutil::stem(src)));
                if c.verbose {
                    eprintln!("  xib {} -> {}", src.display(), target.display());
                }
                if fsutil::newest_mtime(&target).zip(fsutil::newest_mtime(src)).is_some_and(|(o, i)| o > i) {
                    continue;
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
            "xcdatamodeld" | "xcdatamodel" => {
                crate::coredata::compile(src, &dir)?;
            }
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
                if let Some(prev) = seen.get(&target)
                    && prev != src {
                        out.warnings.push(format!(
                            "{} and {} both copy to {}; the later one wins",
                            prev.display(),
                            src.display(),
                            target.display()
                        ));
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
    // Reuse the last compile when no catalog file changed (names, sizes, times).
    let mut fingerprint = format!(
        "{:?}{:?}{}",
        c.app_icon, c.accent_color, c.deployment_target
    );
    for cat in catalogs {
        for f in fsutil::walk_files(cat) {
            let m = std::fs::metadata(&f).ok();
            fingerprint.push_str(&format!(
                "{}|{}|{:?}\n",
                f.display(),
                m.as_ref().map(|m| m.len()).unwrap_or(0),
                m.and_then(|m| m.modified().ok())
            ));
        }
    }
    let key = crate::sha::hex(&crate::sha::sha256(fingerprint.as_bytes()));
    // Compiled catalogs are kept by fingerprint beside the targets' build
    // directories, so targets built from the same catalogs (an app and its
    // extensions) compile them once; `--clean` removes them with the rest.
    let shared = c
        .work
        .parent()
        .unwrap_or(c.work)
        .join("AssetCatalogs")
        .join(&key[..16]);
    let stamp = shared.join("done");
    let carout = shared.join("actool-out");
    let plist_json = shared.join("assetcatalog_generated_info.json");
    if stamp.is_file() && carout.is_dir() {
        if let Some(accent) = &c.accent_color
            && catalog_has_named(catalogs, accent, "colorset")
        {
            out.partial_info_plist
                .insert("NSAccentColorName", accent.as_str().into());
        }
        for e in std::fs::read_dir(&carout)
            .map_err(fsutil::io(&carout))?
            .flatten()
        {
            let p = e.path();
            std::fs::copy(&p, c.bundle.join(fsutil::file_name(&p))).map_err(fsutil::io(&p))?;
        }
        if let Ok(text) = std::fs::read_to_string(&plist_json)
            && let Ok(j) = sabled::json::Json::parse(&text)
        {
            crate::infoplist::merge(&mut out.partial_info_plist, &Plist::from_json(&j));
        }
        return Ok(());
    }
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
                out.warnings.push(format!(
                    "asset {n} is defined in more than one catalog; using {}",
                    cat.display()
                ));
                fsutil::remove(&target)?;
            }
            // Copied, not symlinked: AssetKit does not follow symlinked set directories.
            if fsutil::ext(&p) == "appiconset" {
                if !stage_app_icon(&p, &target, &mut out.warnings)? {
                    continue;
                }
            } else {
                fsutil::copy_tree(&p, &target, &|rel| fsutil::file_name(rel) == ".DS_Store")?;
            }
            has_content |= catalog_has_content(&p);
        }
    }
    normalize_sets(&merged, &mut out.warnings)?;
    rasterize_pdfs(&merged, c.verbose, &mut out.warnings)?;
    convert_heic(&merged, c.verbose)?;
    if let Some(accent) = &c.accent_color
        && catalog_has_named(catalogs, accent, "colorset")
    {
        out.partial_info_plist
            .insert("NSAccentColorName", accent.as_str().into());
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
    fsutil::remove(&carout)?;
    fsutil::mkdirs(&shared)?;
    crate::fsutil::Tool::new(actool, "asset catalog compiler (sable-actool)")
        .arg(&merged)
        .arg("--output")
        .arg(&carout)
        .arg("--deployment-target")
        .arg(c.deployment_target)
        .arg("--plist-json")
        .arg(&plist_json)
        .run(c.verbose)?;
    for e in std::fs::read_dir(&carout)
        .map_err(fsutil::io(&carout))?
        .flatten()
    {
        let p = e.path();
        std::fs::copy(&p, c.bundle.join(fsutil::file_name(&p))).map_err(fsutil::io(&p))?;
    }
    if let Ok(text) = std::fs::read_to_string(&plist_json)
        && let Ok(j) = sabled::json::Json::parse(&text)
    {
        crate::infoplist::merge(&mut out.partial_info_plist, &Plist::from_json(&j));
    }
    fsutil::write(&stamp, &key)?;
    Ok(())
}

fn catalog_has_named(catalogs: &[PathBuf], name: &str, kind: &str) -> bool {
    catalogs.iter().any(|c| {
        fsutil::walk_files(c).iter().any(|f| {
            f.parent()
                .is_some_and(|d| fsutil::file_name(d) == format!("{name}.{kind}"))
        })
    })
}

/// Does a set (or a folder of sets) contain an image file or a colour value?
fn catalog_has_content(p: &Path) -> bool {
    fsutil::walk_files(p).iter().any(|f| {
        let e = fsutil::ext(f);
        if matches!(e.as_str(), "png" | "jpg" | "jpeg" | "pdf" | "svg" | "heic") {
            return true;
        }
        if fsutil::file_name(f) == "Contents.json"
            && let Ok(t) = std::fs::read_to_string(f)
        {
            return t.contains("\"color\"") || t.contains("\"filename\"");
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
        collect_sets(c, "", &mut colors, &mut images);
    }
    colors.sort();
    colors.dedup();
    images.sort();
    images.dedup();
    let color_syms: Vec<(String, String)> = colors
        .iter()
        .map(|n| (symbol_name(n, "Color"), n.clone()))
        .collect();
    let image_syms: Vec<(String, String)> = images
        .iter()
        .map(|n| (symbol_name(n, "Image"), n.clone()))
        .collect();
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

fn collect_sets(dir: &Path, ns: &str, colors: &mut Vec<String>, images: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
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
                    .ok()
                    .and_then(|t| sabled::json::Json::parse(&t).ok())
                    .and_then(|group| group.get("properties")?.bool("provides-namespace"))
                    .unwrap_or(false);
                let sub = if provides {
                    format!("{ns}{stem}/")
                } else {
                    ns.to_string()
                };
                collect_sets(&p, &sub, colors, images);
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
            && (cur
                .chars()
                .last()
                .is_some_and(|c| c.is_lowercase() || c.is_ascii_digit())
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

/// Stage an app icon set for AssetKit. Sets without image files are dropped
/// (actool emits nothing for them). A single-size universal 1024 pt icon
/// (Xcode 14+) is expanded into the sizes actool derives from it: iPhone
/// 60 pt @2x/@3x, iPad 76 pt @2x and 83.5 pt @2x, and the 1024 marketing icon.
fn stage_app_icon(src: &Path, dst: &Path, warnings: &mut Vec<String>) -> Result<bool, ApiError> {
    let text = fsutil::read_text(&src.join("Contents.json"))?;
    let j = sabled::json::Json::parse(&text)
        .map_err(|e| ApiError::invalid(format!("{}: {e}", src.display())))?;
    let images = j
        .get("images")
        .map(|i| i.as_array().to_vec())
        .unwrap_or_default();
    let with_files: Vec<&sabled::json::Json> = images
        .iter()
        .filter(|i| i.str("filename").is_some())
        .collect();
    if with_files.is_empty() {
        return Ok(false);
    }
    let single = with_files.iter().find(|i| {
        i.str("idiom") == Some("universal")
            && i.str("size") == Some("1024x1024")
            && i.get("appearances").is_none()
            && i.str("scale").is_none()
    });
    let Some(single) = single else {
        // Per-size icon set: entries without a file are skipped, as actool
        // skips them (with a warning in Xcode).
        fsutil::copy_tree(src, dst, &|_| false)?;
        let mut j2 = j.clone();
        let filtered: Vec<sabled::json::Json> = images
            .iter()
            .filter(|i| {
                i.str("filename").is_some()
                    && IOS_IDIOMS.contains(&i.str("idiom").unwrap_or("universal"))
            })
            .cloned()
            .collect();
        if filtered.len() != images.len() {
            warnings.push(format!(
                "{}: {} icon slot(s) without an image (or for other platforms) left out",
                src.display(),
                images.len() - filtered.len()
            ));
            if filtered.is_empty() {
                fsutil::remove(dst)?;
                return Ok(false);
            }
            if let sabled::json::Json::Obj(m) = &mut j2 {
                m.insert("images".into(), sabled::json::Json::Arr(filtered));
            }
            fsutil::remove(&dst.join("Contents.json"))?;
            fsutil::write(&dst.join("Contents.json"), j2.pretty())?;
        }
        return Ok(true);
    };
    let file = src.join(single.str("filename").unwrap());
    let img = match crate::png::decode(&fsutil::read(&file)?) {
        Ok(i) => i,
        Err(e) => {
            warnings.push(format!("{}: {e}; app icon skipped", file.display()));
            return Ok(false);
        }
    };
    fsutil::mkdirs(dst)?;
    let mut entries = Vec::new();
    for (idiom, points, scale) in [
        ("iphone", 60.0, 2),
        ("iphone", 60.0, 3),
        ("ipad", 76.0, 2),
        ("ipad", 83.5, 2),
        ("ios-marketing", 1024.0, 1),
    ] {
        let px = (points * scale as f64).round() as usize;
        let name = format!("icon-{idiom}-{points}@{scale}x.png");
        let bytes = if px == img.width && px == img.height {
            fsutil::read(&file)?
        } else {
            crate::png::encode(&crate::png::resize(&img, px, px))
        };
        fsutil::write(&dst.join(&name), bytes)?;
        let size = if points.fract() == 0.0 {
            format!("{0}x{0}", points as i64)
        } else {
            format!("{0}x{0}", points)
        };
        entries.push(format!(
            "{{\"filename\":\"{name}\",\"idiom\":\"{idiom}\",\"scale\":\"{scale}x\",\"size\":\"{size}\"}}"
        ));
    }
    fsutil::write(
        &dst.join("Contents.json"),
        format!(
            "{{\"images\":[{}],\"info\":{{\"author\":\"xcode\",\"version\":1}}}}",
            entries.join(",")
        ),
    )?;
    Ok(true)
}

/// actool rasterises PDF images for iOS at build time; AssetKit does not read
/// PDFs, so each PDF in an image set becomes @1x/@2x/@3x PNGs (at the PDF's
/// page size in points) with poppler's `pdftocairo` before AssetKit runs.
/// HEIC/HEIF images in image sets, decoded to PNG (AssetKit reads PNG, JPEG,
/// SVG and, via rasterize_pdfs, PDF). Needs `heif-convert` (libheif).
fn convert_heic(catalog: &Path, verbose: bool) -> Result<(), ApiError> {
    use sabled::json::Json;
    for f in fsutil::walk_files(catalog)
        .into_iter()
        .filter(|f| fsutil::file_name(f) == "Contents.json")
    {
        let set = f.parent().unwrap_or(catalog).to_path_buf();
        if fsutil::ext(&set) != "imageset" {
            continue;
        }
        let text = fsutil::read_text(&f)?;
        let lower = text.to_ascii_lowercase();
        if !lower.contains(".heic") && !lower.contains(".heif") {
            continue;
        }
        let tool = fsutil::which("heif-convert").ok_or_else(|| {
            ApiError::new(
                412,
                "no_heif_convert",
                format!(
                    "{} uses a HEIC image; converting it needs heif-convert (libheif) on PATH (the sable-build image has it)",
                    set.display()
                ),
            )
        })?;
        let Ok(mut j) = Json::parse(&text) else {
            continue;
        };
        let mut images = Vec::new();
        for mut img in j
            .get("images")
            .map(|i| i.as_array().to_vec())
            .unwrap_or_default()
        {
            if let Some(file) = img.str("filename").map(str::to_string)
                && matches!(
                    fsutil::ext(Path::new(&file)).to_ascii_lowercase().as_str(),
                    "heic" | "heif"
                )
            {
                let png = format!("{}.png", fsutil::stem(Path::new(&file)));
                fsutil::Tool::new(&tool, "HEIC decoder (heif-convert)")
                    .arg(set.join(&file))
                    .arg(set.join(&png))
                    .run(verbose)?;
                img = img.set("filename", png.as_str());
            }
            images.push(img);
        }
        if let Json::Obj(m) = &mut j {
            m.insert("images".into(), Json::Arr(images));
        }
        fsutil::remove(&f)?;
        fsutil::write(&f, j.pretty())?;
    }
    Ok(())
}

fn rasterize_pdfs(
    catalog: &Path,
    verbose: bool,
    warnings: &mut Vec<String>,
) -> Result<(), ApiError> {
    let sets: Vec<PathBuf> = fsutil::walk_files(catalog)
        .into_iter()
        .filter(|f| fsutil::file_name(f) == "Contents.json")
        .filter_map(|f| f.parent().map(Path::to_path_buf))
        .filter(|d| fsutil::ext(d) == "imageset")
        .collect();
    for set in sets {
        let text = fsutil::read_text(&set.join("Contents.json"))?;
        if !text.to_ascii_lowercase().contains(".pdf") {
            continue;
        }
        let j = sabled::json::Json::parse(&text)
            .map_err(|e| ApiError::invalid(format!("{}: {e}", set.display())))?;
        let tool = fsutil::which("pdftocairo").ok_or_else(|| {
            ApiError::new(
                412,
                "no_pdftocairo",
                format!(
                    "{} uses a PDF image; rasterising it needs pdftocairo (poppler-utils) on PATH",
                    set.display()
                ),
            )
        })?;
        let mut images = Vec::new();
        for img in j
            .get("images")
            .map(|i| i.as_array().to_vec())
            .unwrap_or_default()
        {
            let Some(file) = img
                .str("filename")
                .filter(|f| f.to_ascii_lowercase().ends_with(".pdf"))
            else {
                images.push(img);
                continue;
            };
            let scales: Vec<u32> = match img.str("scale") {
                Some(s) => vec![s.trim_end_matches('x').parse().unwrap_or(1)],
                None => vec![1, 2, 3],
            };
            let real = std::fs::canonicalize(set.join(file)).unwrap_or_else(|_| set.join(file));
            for scale in scales {
                let stem = format!("{}-{scale}x", fsutil::stem(Path::new(file)));
                let res = Tool::new(&tool, "PDF rasteriser (pdftocairo)")
                    .args(["-png", "-singlefile", "-transp", "-r"])
                    .arg((72 * scale).to_string())
                    .arg(&real)
                    .arg(set.join(&stem))
                    .run(verbose);
                if let Err(e) = res {
                    warnings.push(format!("{}: {}", set.display(), e.message));
                    continue;
                }
                let mut entry = img.clone();
                if let sabled::json::Json::Obj(m) = &mut entry {
                    m.insert(
                        "filename".into(),
                        sabled::json::Json::from(format!("{stem}.png").as_str()),
                    );
                    m.insert(
                        "scale".into(),
                        sabled::json::Json::from(format!("{scale}x").as_str()),
                    );
                }
                images.push(entry);
            }
        }
        let mut doc = j.clone();
        if let sabled::json::Json::Obj(m) = &mut doc {
            m.insert("images".into(), sabled::json::Json::Arr(images));
            m.remove("properties");
        }
        // Replace (not edit through) a possibly symlinked Contents.json.
        fsutil::remove(&set.join("Contents.json"))?;
        fsutil::write(&set.join("Contents.json"), doc.pretty())?;
        for e in std::fs::read_dir(&set).map_err(fsutil::io(&set))?.flatten() {
            if fsutil::ext(&e.path()) == "pdf" {
                fsutil::remove(&e.path())?;
            }
        }
    }
    Ok(())
}

/// Idioms an iOS build uses; actool ignores the others (mac, tv, watch, car, vision).
const IOS_IDIOMS: &[&str] = &["universal", "iphone", "ipad", "ios-marketing"];

/// Light and dark sRGB values of the system colours a colour set may
/// reference (iOS 27 values where known from Interface Builder's output).
fn system_color(name: &str) -> Option<([f64; 4], [f64; 4])> {
    let n = name.trim_end_matches("Color");
    Some(match n {
        "systemRed" => ([1.0, 0.22, 0.235, 1.0], [1.0, 0.259, 0.271, 1.0]),
        "systemOrange" => ([1.0, 0.553, 0.157, 1.0], [1.0, 0.573, 0.188, 1.0]),
        "systemYellow" => ([1.0, 0.8, 0.0, 1.0], [1.0, 0.839, 0.0, 1.0]),
        "systemGreen" => ([0.204, 0.78, 0.349, 1.0], [0.188, 0.82, 0.345, 1.0]),
        "systemMint" => ([0.0, 0.784, 0.702, 1.0], [0.0, 0.855, 0.765, 1.0]),
        "systemTeal" => ([0.0, 0.765, 0.816, 1.0], [0.0, 0.824, 0.878, 1.0]),
        "systemCyan" => ([0.0, 0.753, 0.91, 1.0], [0.235, 0.827, 0.996, 1.0]),
        "systemBlue" => ([0.0, 0.533, 1.0, 1.0], [0.0, 0.569, 1.0, 1.0]),
        "systemIndigo" => ([0.38, 0.333, 0.961, 1.0], [0.427, 0.486, 1.0, 1.0]),
        "systemPurple" => ([0.796, 0.188, 0.878, 1.0], [0.859, 0.204, 0.949, 1.0]),
        "systemPink" => ([1.0, 0.176, 0.333, 1.0], [1.0, 0.216, 0.373, 1.0]),
        "systemBrown" => ([0.675, 0.498, 0.369, 1.0], [0.718, 0.541, 0.4, 1.0]),
        "systemGray" => ([0.557, 0.557, 0.576, 1.0], [0.557, 0.557, 0.576, 1.0]),
        "systemGray2" => ([0.682, 0.682, 0.698, 1.0], [0.388, 0.388, 0.4, 1.0]),
        "systemGray3" => ([0.78, 0.78, 0.8, 1.0], [0.282, 0.282, 0.29, 1.0]),
        "systemGray4" => ([0.82, 0.82, 0.839, 1.0], [0.227, 0.227, 0.235, 1.0]),
        "systemGray5" => ([0.898, 0.898, 0.918, 1.0], [0.173, 0.173, 0.18, 1.0]),
        "systemGray6" => ([0.949, 0.949, 0.969, 1.0], [0.11, 0.11, 0.118, 1.0]),
        "label" => ([0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]),
        "secondaryLabel" => ([0.235, 0.235, 0.263, 0.6], [0.922, 0.922, 0.961, 0.6]),
        "tertiaryLabel" => ([0.235, 0.235, 0.263, 0.3], [0.922, 0.922, 0.961, 0.3]),
        "quaternaryLabel" => ([0.235, 0.235, 0.263, 0.18], [0.922, 0.922, 0.961, 0.16]),
        "systemBackground" => ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 1.0]),
        "secondarySystemBackground" => ([0.949, 0.949, 0.969, 1.0], [0.11, 0.11, 0.118, 1.0]),
        "tertiarySystemBackground" => ([1.0, 1.0, 1.0, 1.0], [0.173, 0.173, 0.18, 1.0]),
        "systemGroupedBackground" => ([0.949, 0.949, 0.969, 1.0], [0.0, 0.0, 0.0, 1.0]),
        "separator" => ([0.235, 0.235, 0.263, 0.29], [0.329, 0.329, 0.345, 0.6]),
        "link" => ([0.0, 0.533, 1.0, 1.0], [0.035, 0.518, 1.0, 1.0]),
        "white" => ([1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 1.0]),
        "black" => ([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0]),
        "clear" => ([0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0]),
        _ => return None,
    })
}

fn color_json(c: [f64; 4]) -> sabled::json::Json {
    use sabled::json::Json;
    Json::obj().set("color-space", "srgb").set(
        "components",
        Json::obj()
            .set("red", format!("{:.3}", c[0]).as_str())
            .set("green", format!("{:.3}", c[1]).as_str())
            .set("blue", format!("{:.3}", c[2]).as_str())
            .set("alpha", format!("{:.3}", c[3]).as_str()),
    )
}

/// Drop entries for non-iOS idioms from colour and image sets, and resolve
/// colour entries that reference a system colour to fixed light/dark values
/// (AssetKit cannot store a system-colour reference). Sets left empty are
/// removed, as actool emits nothing for them on iOS.
fn normalize_sets(catalog: &Path, warnings: &mut Vec<String>) -> Result<(), ApiError> {
    use sabled::json::Json;
    let sets: Vec<PathBuf> = fsutil::walk_files(catalog)
        .into_iter()
        .filter(|f| fsutil::file_name(f) == "Contents.json")
        .filter_map(|f| f.parent().map(Path::to_path_buf))
        .filter(|d| matches!(fsutil::ext(d).as_str(), "colorset" | "imageset" | "dataset"))
        .collect();
    for set in sets {
        let file = set.join("Contents.json");
        let text = fsutil::read_text(&file)?;
        let Ok(mut j) = Json::parse(&text) else {
            continue;
        };
        let key = match fsutil::ext(&set).as_str() {
            "colorset" => "colors",
            "dataset" => "data",
            _ => "images",
        };
        let entries = j
            .get(key)
            .map(|e| e.as_array().to_vec())
            .unwrap_or_default();
        let mut kept = Vec::new();
        let mut changed = false;
        for e in entries {
            let idiom = e.str("idiom").unwrap_or("universal");
            if !IOS_IDIOMS.contains(&idiom) {
                changed = true;
                continue;
            }
            if key == "colors"
                && let Some(reference) = e.get("color").and_then(|c| c.str("reference"))
            {
                changed = true;
                let dark = e
                    .get("appearances")
                    .is_some_and(|a| a.as_array().iter().any(|x| x.str("value") == Some("dark")));
                match system_color(reference) {
                    Some((light, darkc)) => {
                        let mut e2 = e.clone();
                        if let Json::Obj(m) = &mut e2 {
                            m.insert("color".into(), color_json(if dark { darkc } else { light }));
                        }
                        kept.push(e2.clone());
                        if !dark && !text.contains("\"dark\"") {
                            // Keep the dynamic behaviour: add the dark value too.
                            let d = e2
                                .set(
                                    "appearances",
                                    Json::Arr(vec![
                                        Json::obj()
                                            .set("appearance", "luminosity")
                                            .set("value", "dark"),
                                    ]),
                                )
                                .set("color", color_json(darkc));
                            kept.push(d);
                        }
                        warnings.push(format!(
                                "{}: system colour reference {reference} resolved to fixed light/dark values",
                                set.display()
                            ));
                    }
                    None => warnings.push(format!(
                        "{}: system colour reference {reference} is not known; entry dropped",
                        set.display()
                    )),
                }
                continue;
            }
            // An entry without a colour (Xcode's empty AccentColor template)
            // compiles to nothing, as actool leaves it out.
            if key == "colors" && e.get("color").is_none() {
                changed = true;
                continue;
            }
            kept.push(e);
        }
        if !changed {
            continue;
        }
        if kept.is_empty() {
            fsutil::remove(&set)?;
            continue;
        }
        if let Json::Obj(m) = &mut j {
            m.insert(key.into(), Json::Arr(kept));
        }
        fsutil::remove(&file)?;
        fsutil::write(&file, j.pretty())?;
    }
    Ok(())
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
