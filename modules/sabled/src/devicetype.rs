//! Device types (iPhone 17 Pro, iPad Air 13-inch (M3), ...) from the user's
//! own Xcode data, kept in the shared Apple store as
//! `$SABLE_HOME/apple/devicetypes/NAME.simdevicetype/Contents/Resources/{capabilities,profile}.plist`
//! (small property lists only). Each gives a phone its screen, its
//! MobileGestalt answers (`sable sim --device-type`) and its frame drawing.
use crate::apple;
use crate::error::ApiError;
use crate::frame::{Cutout, DeviceSpec, Idiom};
use crate::json::Json;
use crate::store::Paths;
use std::path::{Path, PathBuf};

pub const MAC_DEVICE_TYPES: &str = "/Library/Developer/CoreSimulator/Profiles/DeviceTypes";

#[derive(Clone, Debug)]
pub struct DeviceType {
    pub name: String,
    pub dir: PathBuf,
    pub spec: DeviceSpec,
    pub min_runtime: Option<String>,
    pub max_runtime: Option<String>,
}

pub fn dir(paths: &Paths) -> PathBuf {
    apple::root(paths).join("devicetypes")
}

fn read(dir: &Path) -> Option<DeviceType> {
    let name = dir
        .file_name()?
        .to_str()?
        .strip_suffix(".simdevicetype")?
        .to_string();
    let res = dir.join("Contents/Resources");
    let caps = crate::plist::parse(&std::fs::read(res.join("capabilities.plist")).ok()?).ok()?;
    let spec = DeviceSpec::from_capabilities(&name, &caps)?;
    let profile = std::fs::read(res.join("profile.plist"))
        .ok()
        .and_then(|b| crate::plist::parse(&b).ok())
        .unwrap_or_else(Json::obj);
    Some(DeviceType {
        name,
        dir: dir.to_path_buf(),
        spec,
        min_runtime: profile.str("minRuntimeVersion").map(str::to_string),
        max_runtime: profile.str("maxRuntimeVersion").map(str::to_string),
    })
}

/// Every device type in the store, iPhones first, then iPads, by name.
pub fn list(paths: &Paths) -> Vec<DeviceType> {
    let mut v: Vec<DeviceType> = std::fs::read_dir(dir(paths))
        .map(|rd| rd.flatten().filter_map(|e| read(&e.path())).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| {
        (a.spec.idiom == Idiom::Pad, natural(&a.name))
            .cmp(&(b.spec.idiom == Idiom::Pad, natural(&b.name)))
    });
    v
}

/// Sort key that orders "iPhone 9" before "iPhone 11".
fn natural(s: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((std::mem::take(&mut text), num.parse().unwrap_or(0)));
                num.clear();
            }
            text.push(c);
        }
    }
    out.push((text, num.parse().unwrap_or(0)));
    out
}

pub fn find(paths: &Paths, name: &str) -> Option<DeviceType> {
    let all = list(paths);
    all.iter()
        .find(|t| t.name == name)
        .or_else(|| all.iter().find(|t| t.name.eq_ignore_ascii_case(name)))
        .cloned()
}

/// Copy device types into the store: `src` is one NAME.simdevicetype, or a
/// directory of them (CoreSimulator's Profiles/DeviceTypes). Only iPhones and
/// iPads are kept. Returns the names imported.
pub fn import(paths: &Paths, src: &Path) -> Result<Vec<String>, ApiError> {
    let sources: Vec<PathBuf> = if src.extension().is_some_and(|e| e == "simdevicetype") {
        vec![src.to_path_buf()]
    } else {
        let mut v: Vec<PathBuf> = std::fs::read_dir(src)
            .map_err(|e| ApiError::invalid(format!("{}: {e}", src.display())))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "simdevicetype"))
            .collect();
        v.sort();
        v
    };
    let mut names = Vec::new();
    for s in sources {
        let name = s
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !(name.starts_with("iPhone") || name.starts_with("iPad")) {
            continue;
        }
        let res = s.join("Contents/Resources");
        if !res.join("capabilities.plist").is_file() {
            continue;
        }
        let dst = dir(paths)
            .join(format!("{name}.simdevicetype"))
            .join("Contents/Resources");
        std::fs::create_dir_all(&dst).map_err(ApiError::internal)?;
        for f in ["capabilities.plist", "profile.plist"] {
            if res.join(f).is_file() {
                std::fs::copy(res.join(f), dst.join(f)).map_err(ApiError::internal)?;
            }
        }
        names.push(name);
    }
    if names.is_empty() {
        return Err(ApiError::invalid(format!(
            "{} holds no iPhone or iPad device types",
            src.display()
        ))
        .hint(format!(
            "point at a NAME.simdevicetype or a directory of them (on a Mac: {MAC_DEVICE_TYPES})"
        )));
    }
    Ok(names)
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Can this device type run on an iOS `version` (e.g. "27.2")?
pub fn supports(t: &DeviceType, version: &str) -> bool {
    let v = version_key(version);
    t.min_runtime.as_deref().is_none_or(|m| v >= version_key(m))
        && t.max_runtime.as_deref().is_none_or(|m| v <= version_key(m))
}

/// What the agent needs to fit UIKit to this screen (SABLE_* for the guest):
/// safe areas and status bar by device class. Measured on iPhone 18 Pro;
/// other classes use their published values and are approximations.
pub fn agent_env(t: &DeviceType) -> Vec<(&'static str, String)> {
    let s = &t.spec;
    let (top, bottom, bar) = match (s.idiom, s.home_button, s.cutout) {
        (Idiom::Phone, true, _) => (20.0, 0.0, 20.0),
        (Idiom::Phone, false, Cutout::DynamicIsland) => {
            (if s.width >= 402.0 { 62.0 } else { 59.0 }, 34.0, 54.0)
        }
        (Idiom::Phone, false, _) => (47.0, 34.0, 47.0),
        (Idiom::Pad, true, _) => (20.0, 0.0, 20.0),
        (Idiom::Pad, false, _) => (24.0, 20.0, 24.0),
    };
    let mut env = vec![
        ("SABLE_SAFE_TOP", top.to_string()),
        ("SABLE_SAFE_BOTTOM", bottom.to_string()),
        ("SABLE_STATUS_BAR_HEIGHT", bar.to_string()),
        ("SABLE_CORNER_RADIUS", s.corner_radius.to_string()),
        (
            "SABLE_ARTWORK_SUBTYPE",
            ((s.height * s.scale).round() as u64).to_string(),
        ),
    ];
    if bottom == 0.0 {
        env.push(("SABLE_HOME_AFFORDANCE_ALLOWANCE", "0".into()));
    }
    if s.cutout != Cutout::DynamicIsland {
        env.push(("SABLE_PERIPHERY_TOP", "0".into()));
    }
    env
}

pub fn json(t: &DeviceType) -> Json {
    t.spec
        .json()
        .set("min_runtime", t.min_runtime.clone())
        .set("max_runtime", t.max_runtime.clone())
}
