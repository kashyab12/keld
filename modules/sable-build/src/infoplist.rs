//! Info.plist processing, as Xcode's ProcessInfoPlistFile does it: read
//! INFOPLIST_FILE (expanding `$(VAR)`), merge the keys GENERATE_INFOPLIST_FILE
//! derives from INFOPLIST_KEY_* settings, add the bundle keys and the platform
//! keys every simulator build carries, then the partial plists from compiling
//! resources (asset catalog icons, accent colour).
use crate::fsutil;
use crate::plistw::Plist;
use crate::sdk::Sdk;
use crate::settings::Settings;
use sabled::error::ApiError;
use std::path::Path;

/// INFOPLIST_KEY_<name> settings that are booleans in the plist.
const BOOL_KEYS: &[&str] = &[
    "UIApplicationSupportsIndirectInputEvents",
    "UIRequiresFullScreen",
    "UIStatusBarHidden",
    "UIViewControllerBasedStatusBarAppearance",
    "LSRequiresIPhoneOS",
    "ITSAppUsesNonExemptEncryption",
    "UIFileSharingEnabled",
    "LSSupportsOpeningDocumentsInPlace",
    "UISupportsDocumentBrowser",
    "NSSupportsLiveActivities",
    "NSSupportsLiveActivitiesFrequentUpdates",
    "UIRequiresPersistentWiFi",
    "UIApplicationExitsOnSuspend",
    "GKGameCenterBadgingDisabled",
    "UIStatusBarHidden~ipad",
    "WKRunsIndependentlyOfCompanionApp",
    "WKApplication",
    "UIPrefersShowingLanguageSettings",
    "UISupportsTrueScreenSizeOnMac",
    "NSAccessoryTrackingUsageDescription_unused",
];

/// INFOPLIST_KEY_<name> settings that are space-separated arrays.
const ARRAY_KEYS: &[&str] = &[
    "UISupportedInterfaceOrientations",
    "UIRequiredDeviceCapabilities",
    "UIBackgroundModes",
    "LSApplicationQueriesSchemes",
    "NSUserActivityTypes",
    "UIAppFonts",
    "BGTaskSchedulerPermittedIdentifiers",
];

pub struct Context<'a> {
    pub settings: &'a Settings,
    pub sdk: &'a Sdk,
    pub executable: &'a str,
    pub bundle_id: &'a str,
    pub package_type: &'a str,
    pub deployment_target: &'a str,
    pub is_app: bool,
}

fn expand_all(p: &mut Plist, s: &Settings) {
    match p {
        Plist::Str(v) => {
            if v.contains('$') {
                *v = s.expand(v);
            }
        }
        Plist::Arr(a) => a.iter_mut().for_each(|x| expand_all(x, s)),
        Plist::Dict(m) => {
            let old = std::mem::take(m);
            for (k, mut v) in old {
                expand_all(&mut v, s);
                let k = if k.contains('$') { s.expand(&k) } else { k };
                m.insert(k, v);
            }
        }
        _ => {}
    }
}

pub fn process(c: &Context, source: Option<&Path>) -> Result<Plist, ApiError> {
    let s = c.settings;
    let mut p = match source {
        Some(path) => {
            let data = fsutil::read(path)?;
            let mut p = Plist::parse(&data)
                .map_err(|e| ApiError::invalid(format!("{}: {e}", path.display())))?;
            expand_all(&mut p, s);
            p
        }
        None => Plist::dict(),
    };
    if !matches!(p, Plist::Dict(_)) {
        return Err(ApiError::invalid("Info.plist must be a dictionary"));
    }
    if s.bool("GENERATE_INFOPLIST_FILE") {
        generated_keys(c, &mut p);
    }
    let mut put = |k: &str, v: Plist| {
        if !p.contains(k) {
            p.insert(k, v);
        }
    };
    if s.bool("GENERATE_INFOPLIST_FILE") || source.is_none() {
        put(
            "CFBundleDevelopmentRegion",
            s.get("DEVELOPMENT_LANGUAGE").into(),
        );
        put("CFBundleExecutable", c.executable.into());
        put("CFBundleIdentifier", c.bundle_id.into());
        put("CFBundleInfoDictionaryVersion", "6.0".into());
        put("CFBundleName", s.get("PRODUCT_NAME").into());
        put("CFBundlePackageType", c.package_type.into());
        if let Some(v) = s.get_opt("MARKETING_VERSION").filter(|v| !v.is_empty()) {
            put("CFBundleShortVersionString", v.into());
        }
        if let Some(v) = s
            .get_opt("CURRENT_PROJECT_VERSION")
            .filter(|v| !v.is_empty())
        {
            put("CFBundleVersion", v.into());
        }
        if c.is_app {
            put("LSRequiresIPhoneOS", true.into());
        }
    }
    // Keys Xcode always writes for an iphonesimulator product.
    let version = c.sdk.version.as_str();
    p.insert(
        "CFBundleSupportedPlatforms",
        Plist::Arr(vec!["iPhoneSimulator".into()]),
    );
    p.insert("DTCompiler", "com.apple.compilers.llvm.clang.1_0".into());
    p.insert("DTPlatformBuild", c.sdk.build.as_str().into());
    p.insert("DTPlatformName", "iphonesimulator".into());
    p.insert("DTPlatformVersion", version.into());
    p.insert("DTSDKBuild", c.sdk.build.as_str().into());
    p.insert("DTSDKName", format!("iphonesimulator{version}").into());
    let xv = c.sdk.record.str("xcode_version").unwrap_or("");
    if !xv.is_empty() {
        let parts: Vec<u32> = xv.split('.').map(|x| x.parse().unwrap_or(0)).collect();
        let dt = format!(
            "{}{}{}",
            parts.first().unwrap_or(&0),
            parts.get(1).unwrap_or(&0),
            parts.get(2).unwrap_or(&0)
        );
        p.insert("DTXcode", format!("{dt:0>4}").into());
        p.insert(
            "DTXcodeBuild",
            c.sdk.record.str("xcode_build").unwrap_or("").into(),
        );
    }
    p.insert("MinimumOSVersion", c.deployment_target.into());
    let family: Vec<Plist> = s
        .get("TARGETED_DEVICE_FAMILY")
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter_map(|x| x.trim().parse::<i64>().ok())
        .filter(|f| *f == 1 || *f == 2)
        .map(Plist::Int)
        .collect();
    p.insert(
        "UIDeviceFamily",
        Plist::Arr(if family.is_empty() {
            vec![Plist::Int(1)]
        } else {
            family
        }),
    );
    // Bundle keys always reflect the build, even when the file hardcodes them.
    if let Some(Plist::Str(e)) = p.get("CFBundleExecutable")
        && e.is_empty()
    {
        p.insert("CFBundleExecutable", c.executable.into());
    }
    Ok(p)
}

fn generated_keys(c: &Context, p: &mut Plist) {
    let s = c.settings;
    let mut keys: Vec<String> = Vec::new();
    for name in all_setting_names(s) {
        if let Some(k) = name.strip_prefix("INFOPLIST_KEY_") {
            keys.push(k.to_string());
        }
    }
    for k in keys {
        let value = s.get(&format!("INFOPLIST_KEY_{k}"));
        if value.is_empty() {
            continue;
        }
        match k.as_str() {
            "UIApplicationSceneManifest_Generation" => {
                if s.bool("INFOPLIST_KEY_UIApplicationSceneManifest_Generation")
                    && !p.contains("UIApplicationSceneManifest")
                {
                    p.insert(
                        "UIApplicationSceneManifest",
                        Plist::dict().set("UIApplicationSupportsMultipleScenes", true),
                    );
                }
            }
            "UILaunchScreen_Generation" => {
                if s.bool("INFOPLIST_KEY_UILaunchScreen_Generation")
                    && !p.contains("UILaunchScreen")
                    && !p.contains("UILaunchStoryboardName")
                {
                    p.insert("UILaunchScreen", Plist::dict());
                }
            }
            "UIStatusBarStyle"
            | "UIUserInterfaceStyle"
            | "UILaunchStoryboardName"
            | "UIMainStoryboardFile" => put_if_absent(p, &k, value.into()),
            _ => {
                let (base, suffix) = match k.split_once('_') {
                    Some((b, "iPhone")) => (b.to_string(), "~iphone"),
                    Some((b, "iPad")) => (b.to_string(), "~ipad"),
                    _ => (k.clone(), ""),
                };
                let key = format!("{base}{suffix}");
                let v = if ARRAY_KEYS.contains(&base.as_str()) {
                    Plist::Arr(value.split_whitespace().map(Plist::from).collect())
                } else if BOOL_KEYS.contains(&base.as_str()) {
                    Plist::Bool(matches!(
                        value.to_ascii_uppercase().as_str(),
                        "YES" | "TRUE" | "1"
                    ))
                } else {
                    Plist::Str(value)
                };
                put_if_absent(p, &key, v);
            }
        }
    }
}

fn put_if_absent(p: &mut Plist, k: &str, v: Plist) {
    if !p.contains(k) {
        p.insert(k, v);
    }
}

fn all_setting_names(s: &Settings) -> Vec<String> {
    s.names()
}

/// Merge a partial plist (asset catalog, storyboard) into `p`, without
/// overriding keys the project set explicitly.
pub fn merge(p: &mut Plist, partial: &Plist) {
    if let Plist::Dict(m) = partial {
        for (k, v) in m {
            match (p.get_mut(k), v) {
                (Some(Plist::Dict(_)), Plist::Dict(_)) => {
                    let mut existing = p.get(k).cloned().unwrap();
                    merge(&mut existing, v);
                    p.insert(k, existing);
                }
                (Some(_), _) => {}
                (None, _) => p.insert(k, v.clone()),
            }
        }
    }
}
