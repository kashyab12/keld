//! The fork server (`sable sim --zygote DIR`, darwin/zygote.rs) with Apple's
//! real simulator runtime: launches forked from a template behave like
//! launches that are not.
//!
//! - The Foundation fixtures print exactly what the real Simulator printed,
//!   on the launch that builds the template and on one forked from it.
//! - Each forked launch is its own process to the guest: its own pid (as
//!   getpid and NSProcessInfo see it), random numbers and UUIDs, arguments
//!   and exit status, and libdispatch works.
//! - The UIKit template app and the SwiftUI SandboxDemo render the same
//!   first frame, byte for byte, with and without the fork server.
//!
//! Inputs come from scripts/real-runtime.sh (Apple's files never enter the
//! repository): SABLE_SIM_ROOT, SABLE_SIM_FIXTURES (foundation_tool,
//! runloop_tool, identity_tool), and for the apps
//! SABLE_SIM_APPS (UIKitTemplate.app, SandboxDemo.app), SABLE_SIM_AGENT
//! (libSableAgent.dylib) and SABLE_SIM_DEVICE_TYPE. Without them the tests
//! skip, unless SABLE_REQUIRE_SIM=1; SABLE_SIM_NO_APPS=1 skips the apps.
//! The host libraries are Sable's own unless SABLE_SIM_HOST_LIBS names others.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

fn require(what: &str) {
    assert!(
        std::env::var("SABLE_REQUIRE_SIM").is_err(),
        "SABLE_REQUIRE_SIM set but {what} are missing"
    );
    eprintln!("skipping: run scripts/real-runtime.sh to provide {what}");
}

/// A fresh fork-server directory, its templates stopped on drop.
struct ZygoteDir(PathBuf);

impl ZygoteDir {
    fn new(tag: &str) -> Self {
        let d =
            std::env::temp_dir().join(format!("sable-zygote-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        ZygoteDir(d)
    }
}

impl Drop for ZygoteDir {
    fn drop(&mut self) {
        let dir = self.0.to_string_lossy().into_owned();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            let Ok(argv) = std::fs::read(e.path().join("cmdline")) else {
                continue;
            };
            let argv: Vec<&[u8]> = argv.split(|&b| b == 0).collect();
            let ours = argv
                .iter()
                .position(|a| *a == b"--zygote-serve")
                .and_then(|i| argv.get(i + 1))
                .is_some_and(|s| s.starts_with(dir.as_bytes()));
            if ours {
                let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sim(root: &Path, zygote: Option<&Path>) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_sable"));
    c.arg("sim");
    if let Some(z) = zygote {
        c.arg("--zygote").arg(z);
    }
    c.arg("--root").arg(root);
    c
}

/// Run to completion with a deadline: (status code, stdout, stderr).
fn run(mut c: Command, secs: u64) -> (Option<i32>, String, String) {
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sable sim");
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if child.try_wait().expect("wait").is_some() {
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().expect("output");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn tools_through_the_zygote_print_what_the_real_simulator_printed() {
    let (Some(root), Some(bins)) = (env_path("SABLE_SIM_ROOT"), env_path("SABLE_SIM_FIXTURES"))
    else {
        return require("the simulator runtime and fixtures");
    };
    let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/sim");
    let z = ZygoteDir::new("tools");
    for name in ["foundation_tool", "runloop_tool"] {
        let expected =
            std::fs::read_to_string(expected_dir.join(format!("{name}.expected"))).unwrap();
        for launch in ["builds the template", "forked from it"] {
            let mut c = sim(&root, Some(&z.0));
            c.arg(bins.join(name));
            let (code, stdout, stderr) = run(c, 300);
            assert_eq!(
                code,
                Some(0),
                "{name}, launch that {launch}: stderr:\n{stderr}"
            );
            assert_eq!(
                stdout, expected,
                "{name}, launch that {launch}: stdout differs from the real Simulator"
            );
        }
    }
}

fn values(out: &str) -> std::collections::HashMap<String, String> {
    out.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn forked_launches_are_their_own_processes() {
    let (Some(root), Some(bins)) = (env_path("SABLE_SIM_ROOT"), env_path("SABLE_SIM_FIXTURES"))
    else {
        return require("the simulator runtime and fixtures");
    };
    let tool = bins.join("identity_tool");
    assert!(tool.is_file(), "missing fixture binary {}", tool.display());
    let z = ZygoteDir::new("identity");
    let mut seen: Vec<std::collections::HashMap<String, String>> = vec![];
    for i in 0..4 {
        // each launch has its own data container; they share one template
        let home = z.0.with_extension(format!("home{i}"));
        let mut c = sim(&root, Some(&z.0));
        c.env("SABLE_SIM_HOME", &home);
        c.arg(&tool).arg("launch").arg("x");
        let (code, stdout, stderr) = run(c, 300);
        // identity_tool returns 3: the client exits with the child's status
        assert_eq!(code, Some(3), "launch {i}: stderr:\n{stderr}");
        let v = values(&stdout);
        assert_eq!(v["pid"], v["processinfo_pid"], "launch {i}: {stdout}");
        assert_eq!(v["args"], "3", "launch {i}: {stdout}");
        assert_eq!(v["dispatch"], "ok", "launch {i}: {stdout}");
        let home = home.to_string_lossy();
        assert_eq!(v["home"], home, "launch {i}: HOME");
        assert_eq!(v["nshome"], home, "launch {i}: NSHomeDirectory");
        assert_eq!(v["tmpdir"], format!("{home}/tmp/"), "launch {i}: TMPDIR");
        seen.push(v);
    }
    let templates = std::fs::read_dir(&z.0)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "sock")
        })
        .count();
    assert_eq!(
        templates, 1,
        "launches with different homes should share one template"
    );
    for key in ["pid", "arc4random", "uuid"] {
        let distinct: HashSet<&String> = seen.iter().map(|v| &v[key]).collect();
        assert_eq!(
            distinct.len(),
            seen.len(),
            "{key} repeats across forked launches: {:?}",
            seen.iter().map(|v| &v[key]).collect::<Vec<_>>()
        );
    }
}

/// Launch an app with `--frames`, wait for its first frame and for it to
/// settle, stop it, and return frame 0001's bytes.
fn first_frame(
    root: &Path,
    zygote: Option<&Path>,
    agent: &Path,
    device_type: &Path,
    exe: &Path,
    work: &Path,
) -> Vec<u8> {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work.join("frames")).unwrap();
    let input = work.join("input");
    let ok = Command::new("mkfifo").arg(&input).status().unwrap();
    assert!(ok.success());
    let mut c = sim(root, zygote);
    c.arg("--device-type")
        .arg(device_type)
        .arg("--agent")
        .arg(agent)
        .arg("--frames")
        .arg(work.join("frames"))
        .arg("--input")
        .arg(&input)
        .arg(exe)
        .env("SABLE_EXIT_AFTER", "120")
        .stdout(std::fs::File::create(work.join("log.txt")).unwrap())
        .stderr(std::fs::File::create(work.join("err.txt")).unwrap());
    let mut child = c.spawn().expect("spawn sable sim");
    // hold the input FIFO open so the agent's input never sees EOF
    let _hold = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&input)
        .unwrap();
    let frame = work.join("frames/0001.bgra");
    let deadline = Instant::now() + Duration::from_secs(120);
    while !work.join("frames/0001.txt").exists() {
        if child.try_wait().unwrap().is_some() || Instant::now() > deadline {
            let _ = child.kill();
            panic!(
                "{} ({}): no first frame; log:\n{}",
                exe.display(),
                if zygote.is_some() { "zygote" } else { "plain" },
                std::fs::read_to_string(work.join("err.txt")).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    let _ = child.kill();
    let _ = child.wait();
    std::fs::read(frame).expect("first frame")
}

#[test]
fn apps_render_the_same_first_frame_through_the_zygote() {
    if std::env::var_os("SABLE_SIM_NO_APPS").is_some() {
        eprintln!("skipping: scripts/real-runtime.sh --no-apps");
        return;
    }
    let (Some(root), Some(apps), Some(agent), Some(device_type)) = (
        env_path("SABLE_SIM_ROOT"),
        env_path("SABLE_SIM_APPS"),
        env_path("SABLE_SIM_AGENT"),
        env_path("SABLE_SIM_DEVICE_TYPE"),
    ) else {
        return require("the simulator runtime, apps and agent");
    };
    for app in ["UIKitTemplate", "SandboxDemo"] {
        let exe = apps.join(format!("{app}.app/{app}"));
        assert!(exe.is_file(), "missing app {}", exe.display());
        let z = ZygoteDir::new(app);
        let work = std::env::temp_dir().join(format!("sable-zygote-frames-{}", std::process::id()));
        let plain = first_frame(&root, None, &agent, &device_type, &exe, &work.join("plain"));
        for launch in ["builds the template", "forked from it"] {
            let forked = first_frame(
                &root,
                Some(&z.0),
                &agent,
                &device_type,
                &exe,
                &work.join("zygote"),
            );
            assert_eq!(plain.len(), forked.len(), "{app}: frame sizes differ");
            let differing = plain.iter().zip(&forked).filter(|(a, b)| a != b).count();
            assert_eq!(
                differing, 0,
                "{app}, launch that {launch}: {differing} bytes of the first frame differ from a plain launch"
            );
        }
        let _ = std::fs::remove_dir_all(&work);
    }
}

fn socks(d: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(d)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "sock"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn templates_expire_and_stay_under_the_memory_cap() {
    let (Some(root), Some(bins)) = (env_path("SABLE_SIM_ROOT"), env_path("SABLE_SIM_FIXTURES"))
    else {
        return require("the simulator runtime and fixtures");
    };
    // idle: a template exits after SABLE_ZYGOTE_IDLE seconds without a launch
    let z = ZygoteDir::new("idle");
    let mut c = sim(&root, Some(&z.0));
    c.env("SABLE_ZYGOTE_IDLE", "2")
        .arg(bins.join("identity_tool"));
    let (code, _, stderr) = run(c, 300);
    assert_eq!(code, Some(3), "stderr:\n{stderr}");
    assert_eq!(socks(&z.0).len(), 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !socks(&z.0).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(socks(&z.0).is_empty(), "the idle template did not exit");

    // cap: with no room for parked memory, a new template stops the older one
    let z = ZygoteDir::new("cap");
    for name in ["identity_tool", "foundation_tool"] {
        let mut c = sim(&root, Some(&z.0));
        c.env("SABLE_ZYGOTE_MAX_MB", "0").arg(bins.join(name));
        let (code, _, stderr) = run(c, 300);
        assert!(
            code == Some(3) || code == Some(0),
            "{name}: stderr:\n{stderr}"
        );
    }
    let left = socks(&z.0);
    assert_eq!(left.len(), 1, "templates left: {left:?}");
}
