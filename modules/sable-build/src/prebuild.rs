//! The SDK's Swift modules, compiled once from their interfaces.
//!
//! An Apple SDK ships its Swift modules as `.swiftinterface` text. Xcode also
//! ships them precompiled for its own compiler (`prebuilt-modules`), which an
//! open-source compiler cannot load, so without this every project's first
//! build compiled SwiftUI, Foundation and the rest from their interfaces, and
//! again for every deployment target (the implicit module cache is keyed by
//! it). Here every module is compiled once, in dependency order and in
//! parallel, into a prebuilt module directory keyed by SDK and compiler; builds
//! pass it with `-prebuilt-module-cache-path`, and the compiler loads those
//! modules for any deployment target. It is derived on the user's machine from
//! their own SDK, like the module cache it replaces.
use crate::build::Log;
use crate::fsutil;
use crate::sdk::Sdk;
use crate::toolchain::Toolchain;
use sabled::error::ApiError;
use sabled::json::Json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

const ARCH: &str = "arm64-apple-ios-simulator";
const DONE: &str = "prebuilt.json";

/// Where the prebuilt modules for this module cache live (same SDK and compiler key).
pub fn dir_for(module_cache: &Path) -> PathBuf {
    let name = fsutil::file_name(module_cache).replace("ModuleCache-", "PrebuiltModules-");
    module_cache.with_file_name(name)
}

/// The compiler flags that load the prebuilt modules, when they are built.
pub fn flags(module_cache: &Path) -> Vec<String> {
    let d = dir_for(module_cache);
    if !d.join(DONE).is_file() {
        return Vec::new();
    }
    vec![
        "-Xfrontend".into(),
        "-prebuilt-module-cache-path".into(),
        "-Xfrontend".into(),
        d.display().to_string(),
    ]
}

struct Module {
    name: String,
    interface: PathBuf,
    target: Option<String>,
    parse_stdlib: bool,
    deps: Vec<String>,
}

/// Every Swift module in the SDK with an arm64 simulator interface.
fn modules(sdk: &Path) -> Vec<Module> {
    let mut dirs = vec![sdk.join("usr/lib/swift")];
    for fw in ["System/Library/Frameworks", "System/Library/SubFrameworks"] {
        if let Ok(rd) = std::fs::read_dir(sdk.join(fw)) {
            for e in rd.flatten() {
                dirs.push(e.path().join("Modules"));
            }
        }
    }
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if fsutil::ext(&p) != "swiftmodule" {
                continue;
            }
            let iface = p.join(format!("{ARCH}.swiftinterface"));
            let Ok(text) = std::fs::read_to_string(&iface) else {
                continue;
            };
            let name = fsutil::stem(&p);
            let flags = text
                .lines()
                .find_map(|l| l.strip_prefix("// swift-module-flags:"))
                .unwrap_or("");
            let words: Vec<&str> = flags.split_whitespace().collect();
            let target = words
                .iter()
                .position(|w| *w == "-target")
                .and_then(|i| words.get(i + 1))
                .map(|s| s.to_string());
            out.push(Module {
                deps: imports(&text),
                parse_stdlib: words.contains(&"-parse-stdlib"),
                target,
                interface: iface,
                name,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Module names an interface imports (`import X`, `@_exported import X.Y`, `import struct X.T`).
fn imports(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let mut words = line.split_whitespace().peekable();
        while let Some(w) = words.peek() {
            if w.starts_with('@')
                || matches!(
                    *w,
                    "public" | "internal" | "package" | "private" | "fileprivate"
                )
            {
                words.next();
            } else {
                break;
            }
        }
        if words.next() != Some("import") {
            continue;
        }
        let mut name = words.next().unwrap_or("");
        if matches!(
            name,
            "struct" | "class" | "enum" | "protocol" | "typealias" | "func" | "var" | "let"
        ) {
            name = words.next().unwrap_or("");
        }
        if let Some(first) = name.split('.').next()
            && !first.is_empty()
        {
            out.insert(first.to_string());
        }
    }
    out.into_iter().collect()
}

/// Parallel compile jobs: one per core, fewer when memory is short (a large
/// interface such as SwiftUI's takes over a gigabyte to compile).
fn jobs() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mem_gb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| {
            m.lines()
                .find(|l| l.starts_with("MemAvailable:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|k| k.parse::<u64>().ok())
        })
        .map(|kb| kb / (1024 * 1024));
    match mem_gb {
        Some(g) => cores.min(((g * 2) / 3).max(1) as usize),
        None => cores,
    }
}

/// Build the prebuilt modules unless they are there. Returns their directory.
pub fn ensure(
    sdk: &Sdk,
    tc: &Toolchain,
    module_cache: &Path,
    log: &Log,
) -> Result<PathBuf, ApiError> {
    let out = dir_for(module_cache);
    if out.join(DONE).is_file() {
        return Ok(out);
    }
    let r = build(sdk, tc, module_cache, log)?;
    log.step(format!(
        "compiled {} of the SDK's {} Swift modules once in {:.1}s ({} jobs); later builds reuse them",
        r.num("built").unwrap_or(0.0),
        r.num("modules").unwrap_or(0.0),
        r.num("seconds").unwrap_or(0.0),
        r.num("jobs").unwrap_or(0.0)
    ));
    Ok(out)
}

/// Compile every SDK Swift module from its interface, dependencies first.
pub fn build(sdk: &Sdk, tc: &Toolchain, module_cache: &Path, log: &Log) -> Result<Json, ApiError> {
    let started = Instant::now();
    let out = dir_for(module_cache);
    let partial = out.with_file_name(format!(".{}.partial", fsutil::file_name(&out)));
    fsutil::remove(&partial)?;
    fsutil::mkdirs(&partial)?;
    fsutil::mkdirs(module_cache)?;
    let mods = modules(&sdk.sdk);
    let names: BTreeSet<String> = mods.iter().map(|m| m.name.clone()).collect();
    let jobs = jobs();
    log.step(format!(
        "compiling the SDK's {} Swift modules from their interfaces, once per SDK and compiler ({jobs} jobs)",
        mods.len()
    ));
    // Remaining in-SDK dependencies per module, and who waits on whom.
    let mut waiting: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in &mods {
        let deps: Vec<&String> = m
            .deps
            .iter()
            .filter(|d| names.contains(*d) && **d != m.name)
            .collect();
        waiting.insert(m.name.clone(), deps.len());
        for d in deps {
            dependents
                .entry(d.clone())
                .or_default()
                .push(m.name.clone());
        }
    }
    struct State {
        ready: Vec<String>,
        waiting: BTreeMap<String, usize>,
        running: usize,
        failed: Vec<String>,
        built: usize,
    }
    let ready: Vec<String> = waiting
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let state = Arc::new((
        Mutex::new(State {
            ready,
            waiting,
            running: 0,
            failed: Vec::new(),
            built: 0,
        }),
        Condvar::new(),
    ));
    let by_name: Arc<BTreeMap<String, Module>> =
        Arc::new(mods.into_iter().map(|m| (m.name.clone(), m)).collect());
    let dependents = Arc::new(dependents);
    let version = sdk.version.clone();
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            let state = state.clone();
            let by_name = by_name.clone();
            let dependents = dependents.clone();
            let partial = partial.clone();
            let version = version.clone();
            scope.spawn(move || {
                loop {
                    let name = {
                        let (lock, cv) = &*state;
                        let mut s = lock.lock().unwrap();
                        loop {
                            if let Some(n) = s.ready.pop() {
                                s.running += 1;
                                break Some(n);
                            }
                            if s.running == 0 {
                                break None;
                            }
                            s = cv.wait(s).unwrap();
                        }
                    };
                    let Some(name) = name else {
                        state.1.notify_all();
                        return;
                    };
                    let m = &by_name[&name];
                    let ok = compile(m, sdk, tc, module_cache, &partial, &version);
                    let (lock, cv) = &*state;
                    let mut s = lock.lock().unwrap();
                    s.running -= 1;
                    if ok {
                        s.built += 1;
                    } else {
                        s.failed.push(name.clone());
                    }
                    for d in dependents.get(&name).into_iter().flatten() {
                        if let Some(n) = s.waiting.get_mut(d) {
                            *n -= 1;
                            if *n == 0 {
                                s.ready.push(d.clone());
                            }
                        }
                    }
                    cv.notify_all();
                }
            });
        }
    });
    let s = state.0.lock().unwrap();
    // Modules in an import cycle never became ready; the compiler builds
    // them implicitly when a project imports them.
    let stuck: Vec<String> = s
        .waiting
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(k, _)| k.clone())
        .collect();
    let record = Json::obj()
        .set("sdk", sdk.id.as_str())
        .set("compiler", tc.swift_version.as_str())
        .set("modules", by_name.len() as f64)
        .set("built", s.built as f64)
        .set(
            "failed",
            Json::Arr(s.failed.iter().map(|f| Json::Str(f.clone())).collect()),
        )
        .set(
            "not_scheduled",
            Json::Arr(stuck.iter().map(|f| Json::Str(f.clone())).collect()),
        )
        .set("jobs", jobs as f64)
        .set(
            "seconds",
            (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        );
    fsutil::write(&partial.join(DONE), record.pretty() + "\n")?;
    fsutil::remove(&out)?;
    std::fs::rename(&partial, &out).map_err(fsutil::io(&out))?;
    Ok(record)
}

fn compile(
    m: &Module,
    sdk: &Sdk,
    tc: &Toolchain,
    module_cache: &Path,
    out: &Path,
    version: &str,
) -> bool {
    let dest = out.join(format!("{}.swiftmodule", m.name));
    if fsutil::mkdirs(&dest).is_err() {
        return false;
    }
    let target = m
        .target
        .clone()
        .unwrap_or_else(|| format!("arm64-apple-ios{version}-simulator"));
    let mut cmd = std::process::Command::new(&tc.swiftc);
    cmd.args(["-frontend", "-compile-module-from-interface"])
        .arg(&m.interface)
        .args(["-module-name", &m.name])
        .arg("-o")
        .arg(dest.join(format!("{ARCH}.swiftmodule")))
        .args(["-target", &target])
        .arg("-sdk")
        .arg(&sdk.sdk)
        .arg("-resource-dir")
        .arg(&sdk.swift_resource)
        .arg("-module-cache-path")
        .arg(module_cache)
        .arg("-prebuilt-module-cache-path")
        .arg(out)
        .args(["-Xcc", "-resource-dir", "-Xcc"])
        .arg(&sdk.clang_resource)
        .args(tc.plugin_flags());
    if m.parse_stdlib {
        cmd.arg("-parse-stdlib");
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::imports;

    #[test]
    fn reads_imports_of_an_interface() {
        let t = "// swift-module-flags: -target x\nimport Swift\n@_exported import Foundation\n\
                 @_implementationOnly import os.log\nimport struct CoreGraphics.CGFloat\n\
                 public import SwiftUICore\n// import Nope\nlet x = 1\n";
        assert_eq!(
            imports(t),
            ["CoreGraphics", "Foundation", "Swift", "SwiftUICore", "os"]
        );
    }
}
