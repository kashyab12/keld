//! `sable sdk` and `sable build`: build real iOS app projects on Linux into
//! iOS Simulator apps (arm64-apple-ios-simulator) that run on Sable and,
//! unchanged, on Apple's Simulator. See docs/build.md.
//!
//! The pieces Apple ships only inside Xcode are handled as follows:
//! the iPhoneSimulator SDK and the toolchain's Swift/clang runtime pieces are
//! imported from the user's own Xcode into the shared Apple asset store
//! (`sabled::apple`, [`sdk`]); compilers and the linker are the open-source
//! Swift toolchain and upstream LLVM lld, run as processes ([`toolchain`]);
//! storyboards and xibs compile with our own NIB compiler ([`nib`]); asset
//! catalogs, closed macro plugins and the rest are listed in docs/build.md.
//!
//! No external crates (docs/cli.md): everything here is std plus `sabled`.
pub mod bplist;
pub mod build;
pub mod coredata;
pub mod detect;
pub mod fsutil;
pub mod infoplist;
pub mod mcp;
pub mod nib;
pub mod pbx;
pub mod pkgres;
pub mod plistw;
pub mod png;
pub mod prebuild;
pub mod resources;
pub mod sdk;
pub mod settings;
pub mod sha;
pub mod sign;
pub mod spm;
pub mod strings;
pub mod toolchain;
pub mod xcode;
pub mod xml;

use sabled::daemon::Daemon;
use sabled::error::ApiError;
use sabled::json::Json;
use sabled::store::Paths;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Build;
pub static EXTENSION: Build = Build;

pub const USAGE: &str = "\
Build (iOS Simulator apps from SwiftPM packages, .xcodeproj and .xcworkspace):
  sable sdk import XCODE [--accept-apple-license] [--reference] [--id ID]
                             import the iPhoneSimulator SDK and toolchain pieces from
                             your Xcode.app or Xcode .xip into $SABLE_HOME/apple/sdks
  sable sdk ls | rm ID       list or remove imported SDKs
  sable build [PATH]         build the project at PATH (default .) into a signed .app
      [--scheme S] [--target T] [--configuration Debug|Release] [--sdk ID]
      [-o|--output DIR] [--derived-data DIR] [--clean] [-j N] [--skip-scripts] [-v]
      [--run [-d PHONE] [--type T] [--ios V] [--engine E]]  then install and launch it on Sable
      [--simulator [UDID]]               (macOS) then run it on Apple's Simulator
      [--watch [-d PHONE]]               build and run, then rebuild and relaunch on every save
  sable ibtool --compile OUT [--module M] IN.storyboard|IN.xib|IN.xcdatamodeld
                             compile one Interface Builder file or Core Data model
                             (open ibtool/momc replacement; for a model OUT is a directory)";

impl sabled::ext::Extension for Build {
    fn commands(&self) -> &'static [&'static str] {
        &["sdk", "sdks", "build", "ibtool"]
    }
    fn usage(&self) -> &'static str {
        USAGE
    }
    fn run(&self, args: &[String]) -> i32 {
        let json = args.iter().any(|a| a == "--json");
        let result = match args.get(1).map(String::as_str) {
            Some("sdk" | "sdks") => sdk::cli(&args[2..]),
            Some("build") => build_cli(&args[2..]),
            Some("ibtool") => ibtool_cli(&args[2..]),
            _ => Err(Fail::Usage(USAGE.into())),
        };
        match result {
            Ok(code) => code,
            Err(Fail::Usage(m)) => {
                eprintln!("sable: {m}");
                2
            }
            Err(Fail::Api(e)) => {
                if json {
                    println!("{}", e.json().pretty());
                } else {
                    eprintln!("sable: {}", e.message);
                }
                if e.code == "not_supported" { 3 } else { 1 }
            }
        }
    }
    fn mcp_tools(&self) -> Vec<Json> {
        mcp::tools()
    }
    fn mcp_call(
        &self,
        daemon: &Arc<Daemon>,
        name: &str,
        args: &Json,
    ) -> Option<Result<Vec<Json>, ApiError>> {
        mcp::call(daemon, name, args)
    }
}

pub enum Fail {
    Usage(String),
    Api(ApiError),
}
impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Self {
        Fail::Api(e)
    }
}

/// Simple flag parser shared by `sable sdk` and `sable build`: `--name value`
/// options (from `with_value`), boolean flags, and positionals.
pub struct Args {
    pub positional: Vec<String>,
    pub values: Vec<(String, String)>,
    pub flags: Vec<String>,
}
impl Args {
    pub fn parse(
        raw: &[String],
        with_value: &[&str],
        flags: &[&str],
        optional_value: &[&str],
    ) -> Result<Args, Fail> {
        let mut a = Args {
            positional: Vec::new(),
            values: Vec::new(),
            flags: Vec::new(),
        };
        let mut i = 0;
        while i < raw.len() {
            let s = raw[i].as_str();
            let (name, inline) = match s.split_once('=') {
                Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
                _ => (s, None),
            };
            if with_value.contains(&name) {
                let v = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        raw.get(i)
                            .cloned()
                            .ok_or_else(|| Fail::Usage(format!("{name} needs a value")))?
                    }
                };
                a.values.push((name.to_string(), v));
            } else if optional_value.contains(&name) {
                let v = inline.or_else(|| {
                    raw.get(i + 1)
                        .filter(|n| !n.starts_with('-'))
                        .cloned()
                        .inspect(|_| i += 1)
                });
                a.flags.push(name.to_string());
                if let Some(v) = v {
                    a.values.push((name.to_string(), v));
                }
            } else if flags.contains(&name) {
                a.flags.push(name.to_string());
            } else if s.starts_with('-') && s != "-" {
                return Err(Fail::Usage(format!("unknown option {s}\n\n{USAGE}")));
            } else {
                a.positional.push(s.to_string());
            }
            i += 1;
        }
        Ok(a)
    }
    pub fn value(&self, names: &[&str]) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(n, _)| names.contains(&n.as_str()))
            .map(|(_, v)| v.as_str())
    }
    pub fn flag(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|f| names.contains(&f.as_str()))
    }
}

fn build_cli(raw: &[String]) -> Result<i32, Fail> {
    let a = Args::parse(
        raw,
        &[
            "--scheme",
            "--target",
            "--configuration",
            "-c",
            "--sdk",
            "-o",
            "--output",
            "--derived-data",
            "-j",
            "--jobs",
            "-d",
            "--device",
            "--engine",
            "--type",
            "--ios",
        ],
        &[
            "--run",
            "--clean",
            "--skip-scripts",
            "-v",
            "--verbose",
            "--json",
            "--progress",
            "--list",
            "--watch",
        ],
        &["--simulator"],
    )?;
    if a.positional.len() > 1 {
        return Err(Fail::Usage(format!(
            "sable build takes one PATH, got {}",
            a.positional.join(" ")
        )));
    }
    let json = a.flag(&["--json"]);
    let request = build::Request {
        path: PathBuf::from(a.positional.first().map(String::as_str).unwrap_or(".")),
        scheme: a.value(&["--scheme"]).map(str::to_string),
        target: a.value(&["--target"]).map(str::to_string),
        configuration: a.value(&["--configuration", "-c"]).map(str::to_string),
        sdk: a.value(&["--sdk"]).map(str::to_string),
        output: a.value(&["-o", "--output"]).map(PathBuf::from),
        derived_data: a.value(&["--derived-data"]).map(PathBuf::from),
        clean: a.flag(&["--clean"]),
        jobs: a
            .value(&["-j", "--jobs"])
            .map(|j| {
                j.parse()
                    .map_err(|_| Fail::Usage(format!("-j {j}: not a number")))
            })
            .transpose()?,
        skip_scripts: a.flag(&["--skip-scripts"]),
        verbose: a.flag(&["-v", "--verbose"]),
        // --progress keeps the step lines on stderr with --json (sabled's build jobs)
        quiet: json && !a.flag(&["--progress"]),
    };
    let paths = Paths::from_env();
    if a.flag(&["--list"]) {
        let listing = build::list(&request)?;
        if json {
            println!("{}", listing.pretty());
        } else {
            println!("{}", build::list_text(&listing));
        }
        return Ok(0);
    }
    if a.flag(&["--watch"]) {
        return watch(&a, &request);
    }
    let product = build::build(&paths, &request)?;
    if a.flag(&["--simulator"]) {
        let udid = a.value(&["--simulator"]);
        let launched = toolchain::run_on_simulator(&product.app, &product.bundle_id, udid)?;
        if json {
            println!("{}", product.json().set("simulator", launched).pretty());
        } else {
            println!("{}", product.summary());
            println!(
                "{} is running on Apple's Simulator {} (pid {})",
                product.bundle_id,
                launched.str("udid").unwrap_or(""),
                launched.num("pid").unwrap_or(0.0)
            );
        }
        return Ok(0);
    }
    if a.flag(&["--run"]) {
        if !json {
            println!("{}", product.summary());
        }
        let device = a.value(&["-d", "--device"]);
        let ios = match a.value(&["--ios"]) {
            Some(v) => Some(v.to_string()),
            None if device.is_none() => build::runtime_for(&Paths::from_env(), &product.sdk),
            None => None,
        };
        return Ok(sabled::cli::run_app_on(
            &product.app,
            device,
            a.value(&["--engine"]),
            a.value(&["--type"]),
            ios.as_deref(),
            json,
        ));
    }
    if json {
        println!("{}", product.json().pretty());
    } else {
        println!("{}", product.summary());
    }
    Ok(0)
}

/// `sable build --watch`: build and run through sabled's build jobs (so the
/// viewer shows each build's log and the app), follow the app's log, and on
/// every saved change build and relaunch again on the same phone.
fn watch(a: &Args, request: &build::Request) -> Result<i32, Fail> {
    use std::io::{Read, Write};
    let paths = Paths::from_env();
    let project = fsutil::absolute(&request.path);
    let c = sabled::cli::Client::connect(&paths, true)?;
    let mut body = Json::obj()
        .set("path", project.display().to_string())
        .set("run", true);
    for (k, v) in [
        ("scheme", &request.scheme),
        ("target", &request.target),
        ("configuration", &request.configuration),
    ] {
        if let Some(v) = v {
            body = body.set(k, v.as_str());
        }
    }
    if let Some(p) = a.value(&["-d", "--device"]) {
        body = body.set("phone", p);
    }
    let snapshot = || build::tree_snapshot(&project).unwrap_or_default();
    loop {
        let before = snapshot();
        let started = std::time::Instant::now();
        let job = c.call("POST", "/v1/builds", Some(body.clone()))?;
        let id = job.str("id").unwrap_or("").to_string();
        if let Ok(resp) = c.raw(
            "GET",
            &format!("/v1/builds/{id}/log?follow=1"),
            "",
            &[],
            None,
        ) {
            let mut r = resp.reader;
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let _ = std::io::stderr().write_all(&buf[..n]);
            }
        }
        let st = c.call("GET", &format!("/v1/builds/{id}"), None)?;
        let device = st
            .get("run")
            .and_then(|r| r.get("device"))
            .and_then(|d| d.str("id"))
            .map(str::to_string);
        // The app's own output until the next change, on the same phone.
        let mut log_stream = None;
        match &device {
            Some(dev) => {
                body = body.set("phone", dev.as_str());
                eprintln!(
                    "watching {} for changes (built and running in {:.1}s; Ctrl-C stops)",
                    project.display(),
                    started.elapsed().as_secs_f64()
                );
                if let Ok(resp) = c.raw(
                    "GET",
                    &format!("/v1/devices/{dev}/logs?tail=0&follow=1"),
                    "",
                    &[],
                    None,
                ) {
                    log_stream = resp.reader.get_ref().try_clone().ok();
                    let mut r = resp.reader;
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut r, &mut std::io::stdout());
                    });
                }
            }
            None => eprintln!("build or launch failed (above); fix it and save to try again"),
        }
        // Wait for a change, then for the files to settle (editors save in steps).
        let mut seen = before;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let now = snapshot();
            if now != seen {
                seen = now;
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    let again = snapshot();
                    if again == seen {
                        break;
                    }
                    seen = again;
                }
                break;
            }
        }
        if let Some(s) = log_stream {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        eprintln!("change detected: rebuilding");
    }
}

fn ibtool_cli(raw: &[String]) -> Result<i32, Fail> {
    let a = Args::parse(raw, &["--compile", "--module"], &["--json"], &[])?;
    let out = a
        .value(&["--compile"])
        .ok_or_else(|| Fail::Usage("sable ibtool --compile OUT [--module M] IN".into()))?;
    let input = a
        .positional
        .first()
        .ok_or_else(|| Fail::Usage("sable ibtool: missing input".into()))?;
    let module = a.value(&["--module"]).unwrap_or("");
    let src = std::path::Path::new(input);
    let result = match fsutil::ext(src).as_str() {
        "storyboard" => nib::compile_storyboard(src, std::path::Path::new(out), module),
        "xib" => nib::compile_xib(src, std::path::Path::new(out), module),
        "xcdatamodeld" | "xcdatamodel" => coredata::compile(src, std::path::Path::new(out))
            .map(|_| ())
            .map_err(|e| e.message),
        _ => {
            return Err(Fail::Usage(format!(
                "{input}: expected a .storyboard or .xib"
            )));
        }
    };
    result.map_err(|e| Fail::Api(ApiError::new(422, "build_failed", format!("{input}: {e}"))))?;
    Ok(0)
}
