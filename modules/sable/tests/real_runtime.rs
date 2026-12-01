//! Unmodified iOS Simulator binaries under Sable's Darwin personality, with
//! Apple's own runtime and Sable's own libsystem_kernel/platform/pthread.
//!
//! Apple's runtime and SDK-built binaries are never in the repository, so the
//! tests only run when scripts/real-runtime.sh provides them:
//!   SABLE_SIM_ROOT      the simulator RuntimeRoot (mounted read-only)
//!   SABLE_SIM_FIXTURES  directory with the fixture binaries built by the script
//!   SABLE_SIM_APPS, SABLE_SIM_AGENT, SABLE_SIM_DEVICE_TYPE
//!                       the milestone-2 apps, Sable's agent and the device type
//!   SABLE_SIM_FRAMES    directory of reference frames: the apps' frames with
//!                       Apple's host libraries, written by a run with
//!                       SABLE_SIM_FRAMES_WRITE=1 (and SABLE_SIM_HOST_LIBS) in
//!                       a separate container on the Mac
//! Set SABLE_REQUIRE_SIM=1 to fail instead of skipping when they are absent,
//! and SABLE_REQUIRE_NO_MACOS=1 to also check that the container holds no
//! macOS binaries (outside the runtime, which ships one host shim itself).
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Each fixture's stdout must equal what the real Simulator printed
/// (fixtures/sim/*.expected, captured with simctl spawn).
const FIXTURES: &[&str] = &[
    "foundation_tool",
    "runloop_tool",
    "libsystem_probe",
    "store_tool",
    "kevent_tool",
    "mach_ports_tool",
    "signal_tool",
    "net_tool",
    "trust_tool",
];

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

fn skip(what: &str) {
    assert!(
        std::env::var("SABLE_REQUIRE_SIM").is_err(),
        "SABLE_REQUIRE_SIM set but {what} are missing"
    );
    eprintln!("skipping: run scripts/real-runtime.sh to provide {what}");
}

#[test]
fn simulator_binaries_match_the_real_simulator() {
    let (Some(root), Some(bins)) = (env_dir("SABLE_SIM_ROOT"), env_dir("SABLE_SIM_FIXTURES"))
    else {
        return skip("the simulator runtime and fixtures");
    };
    check_no_macos_files(&root);
    let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/sim");
    for name in FIXTURES {
        let exe = bins.join(name);
        assert!(exe.is_file(), "missing fixture binary {}", exe.display());
        let out = Command::new(env!("CARGO_BIN_EXE_sable"))
            .arg("sim")
            .arg("--root")
            .arg(&root)
            .arg(&exe)
            .output()
            .expect("run sable sim");
        let expected =
            std::fs::read_to_string(expected_dir.join(format!("{name}.expected"))).unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{name}: exit {:?}\nstderr:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            stdout, expected,
            "{name}: stdout differs from the real Simulator"
        );
    }
}

#[test]
fn entitled_processes_share_files_and_preferences_on_one_phone() {
    let (Some(root), Some(bins)) = (env_dir("SABLE_SIM_ROOT"), env_dir("SABLE_SIM_FIXTURES"))
    else {
        return skip("the simulator runtime and group fixtures");
    };
    let dir = std::env::temp_dir().join(format!("sable-groups-{}", sabled::store::random_hex(8)));
    // Cold launches use the installed executable, as with SABLE_ZYGOTE=0.
    // Both phones use the same broker, as every phone on this runtime does.
    for phone in ["first", "second"] {
        let apps = dir.join(phone).join("apps");
        std::fs::create_dir_all(&apps).unwrap();
        for tool in ["group_tool", "group_reader"] {
            std::fs::copy(bins.join(tool), apps.join(tool)).unwrap();
        }
    }
    let sock = dir.join("broker.sock");
    let mut broker = Command::new(env!("CARGO_BIN_EXE_sable"))
        .args(["sim", "--broker"])
        .arg(&sock)
        .arg("--root")
        .arg(&root)
        .arg("--home")
        .arg(dir.join("daemons"))
        .env("SABLE_BROKER_BUNDLES", dir.join("bundles"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sock.exists() {
        assert!(
            broker.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "the group fixture broker did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let run = |tool: &str, arg: Option<&str>, phone: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_sable"))
            .arg("sim")
            .arg("--root")
            .arg(&root)
            .arg(dir.join(phone).join("apps").join(tool))
            .args(arg)
            .env("SABLE_DAEMON_SOCK", &sock)
            .env("SABLE_SIM_HOME", dir.join(phone).join("data"))
            .output()
            .expect("launch group fixture");
        assert!(
            out.status.success(),
            "{tool}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let mut output = run("group_tool", None, "first");
    output.push_str(&run("group_reader", Some("read"), "first"));
    assert_eq!(
        output,
        include_str!("../fixtures/sim/groups/groups.expected")
    );
    assert_eq!(
        run("group_reader", Some("empty"), "second"),
        "other phone empty: yes\n"
    );
    drop(broker.stdin.take());
    assert!(broker.wait().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}

/// (app, tap point in points on an iPhone 18 Pro (402x874), whether the tap
/// changes the picture). Both apps lay out from the centre, so the point is
/// moved with the device type's screen (`tap_on`).
const APPS: &[(&str, (f64, f64), bool)] = &[
    ("UIKitTemplate", (200.0, 400.0), false),
    ("SandboxDemo", (251.0, 449.0), true), // the "+" button: the counter goes 0 -> 1
];

/// A tap point from the 402x874 reference screen to the device type's main
/// display (capabilities.plist), keeping its offset from the middle across and
/// its fraction of the height down.
fn tap_on(dtype: &Path, (x, y): (f64, f64)) -> (f64, f64) {
    let caps = std::fs::read(dtype.join("Contents/Resources/capabilities.plist"))
        .ok()
        .and_then(|b| sabled::plist::parse(&b).ok());
    let screen = caps.as_ref().and_then(|c| {
        let d = c.get("capabilities")?.get("displays")?.as_array().first()?;
        let s = d.num("scale")?;
        Some((d.num("width")? / s, d.num("height")? / s))
    });
    match screen {
        Some((w, h)) => ((w / 2.0 + (x - 201.0)).round(), (y * h / 874.0).round()),
        None => (x, y),
    }
}

#[test]
fn apps_render_the_same_frames_and_take_taps() {
    if std::env::var_os("SABLE_SIM_NO_APPS").is_some() {
        eprintln!("skipping: scripts/real-runtime.sh --no-apps");
        return;
    }
    let (Some(root), Some(apps), Some(dtype), Some(frames)) = (
        env_dir("SABLE_SIM_ROOT"),
        env_dir("SABLE_SIM_APPS"),
        env_dir("SABLE_SIM_DEVICE_TYPE"),
        env_dir("SABLE_SIM_FRAMES"),
    ) else {
        return skip("the apps, the device type and the reference frames");
    };
    let agent = PathBuf::from(std::env::var_os("SABLE_SIM_AGENT").unwrap_or_default());
    assert!(
        agent.is_file(),
        "SABLE_SIM_AGENT must name libSableAgent.dylib"
    );
    let write = std::env::var_os("SABLE_SIM_FRAMES_WRITE").is_some();
    if !write {
        check_no_macos_files(&root);
    }
    for &(app, tap, changes) in APPS {
        let run = run_app(
            &root,
            &dtype,
            &agent,
            &apps.join(format!("{app}.app/{app}")),
            &[],
            tap_on(&dtype, tap),
        );
        assert!(
            run.log.contains("event type=0 phase=0") && run.log.contains("phase=3"),
            "{app}: UIKit did not dispatch the tap's touch-down and touch-up:\n{}",
            tail(&run.log)
        );
        if changes {
            assert_ne!(
                run.first, run.last,
                "{app}: the tap did not change the picture"
            );
        }
        for (what, got) in [("first", &run.first), ("tapped", &run.last)] {
            let path = frames.join(format!("{app}-{what}.bgra"));
            if write {
                std::fs::write(&path, got).unwrap();
                continue;
            }
            let want = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("reference frame {}: {e}", path.display()));
            assert_eq!(got.len(), want.len(), "{app} {what} frame: size differs");
            let same = got
                .chunks(4)
                .zip(want.chunks(4))
                .filter(|(a, b)| a == b)
                .count();
            let total = got.len() / 4;
            assert!(
                same == total,
                "{app} {what} frame: {same} of {total} pixels ({:.4}%) equal the frame with Apple's host libraries",
                100.0 * same as f64 / total as f64
            );
        }
        eprintln!(
            "{app}: first and tapped frames match ({} bytes each)",
            run.first.len()
        );
    }
}

#[test]
fn private_pickers_refuse_presentation() {
    if std::env::var_os("SABLE_SIM_NO_APPS").is_some() {
        return;
    }
    let (Some(root), Some(apps), Some(dtype), Some(agent)) = (
        env_dir("SABLE_SIM_ROOT"),
        env_dir("SABLE_SIM_APPS"),
        env_dir("SABLE_SIM_DEVICE_TYPE"),
        std::env::var_os("SABLE_SIM_AGENT"),
    ) else {
        return skip("FlowLab, the device type and the simulator agent");
    };
    for (flow, service) in [("photo", "photo_picker"), ("document", "document_picker")] {
        let run = run_app(
            &root,
            &dtype,
            Path::new(&agent),
            &apps.join("FlowLab.app/FlowLab"),
            &["-flow", flow],
            tap_on(&dtype, (201.0, 437.0)),
        );
        assert!(
            run.log.contains(&format!("not_supported: {service}:")),
            "{}",
            tail(&run.log)
        );
        assert!(!run.log.contains("flow: file picker presented"));
    }
}

struct AppRun {
    first: Vec<u8>,
    last: Vec<u8>,
    log: String,
}

/// Launch, wait for the first frame to settle, tap, wait again, quit.
fn run_app(
    root: &Path,
    dtype: &Path,
    agent: &Path,
    exe: &Path,
    args: &[&str],
    tap: (f64, f64),
) -> AppRun {
    let dir = std::env::temp_dir().join(format!(
        "sable-app-{}-{}",
        std::process::id(),
        exe.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let frames = dir.join("frames");
    std::fs::create_dir_all(&frames).unwrap();
    let fifo = dir.join("input");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let log = dir.join("log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_sable"))
        .args(["sim", "--root"])
        .arg(root)
        .arg("--device-type")
        .arg(dtype)
        .arg("--agent")
        .arg(agent)
        .arg("--frames")
        .arg(&frames)
        .arg("--input")
        .arg(&fifo)
        .arg(exe)
        .args(args)
        .env("SABLE_EXIT_AFTER", "180")
        .env("SIMCTL_CHILD_SABLE_AGENT_LOG_EVENTS", "1")
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(Stdio::from(
            std::fs::File::create(dir.join("stderr")).unwrap(),
        ))
        .spawn()
        .expect("run sable sim");
    // opening the FIFO for writing waits for the agent to open it
    let fifo2 = fifo.clone();
    let input = std::thread::spawn(move || std::fs::OpenOptions::new().write(true).open(fifo2));
    let count = || {
        std::fs::read_dir(&frames)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "bgra"))
                    .count()
            })
            .unwrap_or(0)
    };
    // the guest's last words, for a failure message (qualify-report.py symbolizes them)
    let tail = || {
        let text = std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(60)..].join("\n")
    };
    let settle = |after: usize, child: &mut std::process::Child| {
        let start = Instant::now();
        let (mut n, mut changed) = (count(), Instant::now());
        while start.elapsed() < Duration::from_secs(120) {
            std::thread::sleep(Duration::from_millis(250));
            let c = count();
            if c != n {
                n = c;
                changed = Instant::now();
            }
            if n > after && changed.elapsed() > Duration::from_secs(4) {
                return n;
            }
            if let Ok(Some(st)) = child.try_wait() {
                panic!(
                    "{} exited ({st}) with {n} frames; stderr:\n{}",
                    exe.display(),
                    tail()
                );
            }
        }
        panic!(
            "{}: no settled frame after {after} frames; stderr:\n{}",
            exe.display(),
            tail()
        );
    };
    let n1 = settle(0, &mut child);
    let mut input = input.join().unwrap().expect("open the input FIFO");
    for phase in ["began", "ended"] {
        writeln!(
            input,
            r#"{{"type":"touch","phase":"{phase}","x":{},"y":{}}}"#,
            tap.0, tap.1
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    let n2 = settle(n1 - 1, &mut child);
    let _ = writeln!(input, r#"{{"type":"quit"}}"#);
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    let frame = |i: usize| std::fs::read(frames.join(format!("{i:04}.bgra"))).unwrap();
    let mut log_text = std::fs::read_to_string(&log).unwrap_or_default();
    log_text += &std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
    let run = AppRun {
        first: frame(1),
        last: frame(n2),
        log: log_text,
    };
    let _ = std::fs::remove_dir_all(&dir);
    run
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

/// With SABLE_REQUIRE_NO_MACOS=1: no Mach-O file built for macOS (or Mac
/// Catalyst) anywhere in the container except inside the simulator runtime
/// itself, and no SABLE_SIM_HOST_LIBS: the host libraries are Sable's.
fn check_no_macos_files(runtime_root: &Path) {
    if std::env::var_os("SABLE_REQUIRE_NO_MACOS").is_none() {
        return;
    }
    assert!(
        std::env::var_os("SABLE_SIM_HOST_LIBS").is_none(),
        "SABLE_SIM_HOST_LIBS is set: the run would use other host libraries than Sable's"
    );
    // The source tree may be bind-mounted from a developer's Mac. Its ignored
    // output directories (cargo's target/ and artifacts/) can hold macOS
    // builds of Sable or of earlier experiments; the run never opens them, so
    // they don't count. Tracked sources are still scanned.
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let skip: Vec<PathBuf> = ["/proc", "/sys", "/dev"]
        .iter()
        .map(PathBuf::from)
        .chain([runtime_root.canonicalize().unwrap()])
        .chain(
            ["target", "artifacts"]
                .iter()
                .filter_map(|d| workspace.join(d).canonicalize().ok()),
        )
        .collect();
    let mut found = Vec::new();
    let mut scanned = 0usize;
    let mut stack = vec![PathBuf::from("/")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !skip.contains(&p) {
                    stack.push(p);
                }
            } else if ft.is_file() {
                scanned += 1;
                if let Some(platform) = macos_platform(&p) {
                    found.push(format!("{} ({platform})", p.display()));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "macOS binaries in the container:\n{}",
        found.join("\n")
    );
    eprintln!("no macOS binaries among {scanned} files outside the runtime");
}

/// Some(platform) when the file is a Mach-O (thin or fat) built for macOS.
fn macos_platform(p: &Path) -> Option<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p).ok()?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).ok()?;
    let slices: Vec<u64> = match magic {
        [0xcf, 0xfa, 0xed, 0xfe] | [0xce, 0xfa, 0xed, 0xfe] => vec![0],
        [0xca, 0xfe, 0xba, 0xbe] => {
            let mut h = [0u8; 4];
            f.read_exact(&mut h).ok()?;
            let n = u32::from_be_bytes(h).min(16);
            let mut v = Vec::new();
            for i in 0..n as u64 {
                let mut a = [0u8; 20];
                f.seek(SeekFrom::Start(8 + i * 20)).ok()?;
                f.read_exact(&mut a).ok()?;
                v.push(u32::from_be_bytes(a[8..12].try_into().unwrap()) as u64);
            }
            v
        }
        _ => return None,
    };
    for off in slices {
        let mut hdr = vec![0u8; 32 + 16384];
        f.seek(SeekFrom::Start(off)).ok()?;
        let n = f.read(&mut hdr).ok()?;
        hdr.truncate(n);
        let u32_at = |o: usize| {
            hdr.get(o..o + 4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        };
        let ncmds = u32_at(16)?;
        let mut o = if u32_at(0)? == 0xfeed_facf { 32 } else { 28 };
        for _ in 0..ncmds.min(512) {
            let (cmd, size) = (u32_at(o)?, u32_at(o + 4)? as usize);
            match (cmd, u32_at(o + 8)) {
                (0x24, _) => return Some("LC_VERSION_MIN_MACOSX"),
                (0x32, Some(1)) => return Some("macOS"),
                (0x32, Some(6)) => return Some("Mac Catalyst"),
                _ => {}
            }
            if size < 8 {
                break;
            }
            o += size;
        }
    }
    None
}
