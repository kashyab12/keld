//! Stress and soak tests for the Darwin kernel personality (kqueue
//! workloops, the workqueue, memory) with Apple's real runtime.
//!
//! The runtime and the SDK-built fixtures come from scripts/real-runtime.sh
//! (or a lab box), as for tests/real_runtime.rs:
//!   SABLE_SIM_ROOT      the simulator RuntimeRoot
//!   SABLE_SIM_FIXTURES  directory with wlstress, wqstress, wqidle and vmfileshare
//!                       (fixtures/sim/stress/*.c) and bridge_tool
//!                       (fixtures/sim/bridge_tool.m)
//!   SABLE_SIM_APPS, SABLE_SIM_AGENT, SABLE_SIM_DEVICE_TYPE
//!                       for the animation soak
//!   SABLE_SIM_XCTEST    directory with KernelTests.xctest
//!                       (fixtures/sim/xctest), and
//!   SABLE_SIM_XCTEST_PLATFORM  Xcode's iPhoneSimulator platform Developer
//!                       directory (XCTest's frameworks), for the xctest run
//! SABLE_REQUIRE_SIM=1 fails instead of skipping when they are absent.
//! SABLE_STRESS_RUNS (default 16) sets how many wlstress runs, 4 at a time.
//! The soak runs only with SABLE_SOAK_SECS set (600 for the 10-minute soak).
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

fn tool(name: &str) -> Option<(PathBuf, PathBuf)> {
    let (Some(root), Some(bins)) = (env_dir("SABLE_SIM_ROOT"), env_dir("SABLE_SIM_FIXTURES"))
    else {
        skip("the simulator runtime and stress fixtures");
        return None;
    };
    let exe = bins.join(name);
    if !exe.is_file() {
        skip(&format!("the {name} fixture"));
        return None;
    }
    Some((root, exe))
}

/// Run a fixture under `sable sim`; (exit status, stdout, stderr tail).
fn run_tool(
    root: &Path,
    exe: &Path,
    args: &[&str],
    limit: Duration,
) -> (Option<i32>, String, String) {
    run_tool_env(root, exe, args, &[], limit)
}

fn run_tool_env(
    root: &Path,
    exe: &Path,
    args: &[&str],
    env: &[(&str, String)],
    limit: Duration,
) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sable"))
        .arg("sim")
        .arg("--root")
        .arg(root)
        .arg(exe)
        .args(args)
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run sable sim");
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > limit {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    let tail: Vec<&str> = err.lines().rev().take(12).collect();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
    )
}

#[test]
fn readonly_memory_entries_keep_live_views_of_files_and_purgable_buffers() {
    let Some((root, exe)) = tool("vmfileshare") else {
        return;
    };
    let (code, stdout, stderr) = run_tool(&root, &exe, &[], Duration::from_secs(60));
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("vmfileshare ok"), "{stdout}");
}

/// libdispatch's workloops under contention: async enqueues, contended
/// dispatch_sync hand-offs, dispatch_async_and_wait, suspend/resume and a
/// dispatch_workloop. Before the kqueue workloop model had owners, every run
/// on a lab Graviton either stopped with "BUG IN LIBDISPATCH: Invalid wlh
/// state" (SIGTRAP) or lost a wake and hung.
#[test]
fn workloop_stress_never_traps_or_hangs() {
    let Some((root, exe)) = tool("wlstress") else {
        return;
    };
    let runs: usize = std::env::var("SABLE_STRESS_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16);
    let failures = std::sync::Mutex::new(Vec::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < runs {
                    let (code, out, err) =
                        run_tool(&root, &exe, &["4000"], Duration::from_secs(120));
                    if code != Some(0) || !out.contains("wlstress ok") {
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("exit {code:?}\nstdout: {out}\nstderr:\n{err}"));
                    }
                }
            });
        }
    });
    let f = failures.into_inner().unwrap();
    assert!(
        f.is_empty(),
        "{} of {runs} wlstress runs failed:\n{}",
        f.len(),
        f.join("\n---\n")
    );
}

/// Every worker thread libdispatch asks for arrives (WQOPS_QUEUE_REQTHREADS
/// with a count): bringing up one of N left the root queue without workers
/// for good, so async work on it never ran and dispatch_apply's helpers piled
/// up (the animation memory leak).
#[test]
fn workqueue_thread_requests_all_arrive() {
    let Some((root, exe)) = tool("wqstress") else {
        return;
    };
    let (code, out, err) = run_tool(&root, &exe, &[], Duration::from_secs(300));
    assert!(
        code == Some(0) && out.contains("wqstress ok"),
        "wqstress: exit {code:?}\nstdout: {out}\nstderr:\n{err}"
    );
}

/// Idle workqueue threads retire after 5 s, keeping one, as XNU's: after a
/// burst of parallel work and 8 idle seconds a process has a handful of
/// threads (2 on the real Simulator), not a worker per CPU forever.
#[test]
fn idle_workqueue_threads_retire() {
    let Some((root, exe)) = tool("wqidle") else {
        return;
    };
    let (code, out, err) = run_tool(&root, &exe, &[], Duration::from_secs(120));
    assert!(
        code == Some(0) && out.contains("wqidle busy="),
        "wqidle: exit {code:?}\nstdout: {out}\nstderr:\n{err}"
    );
}

/// An XCTest bundle of kernel-level tests (threads, dispatch, Mach
/// messages, kqueue, files, signals, sockets, memory, run loop timers), run
/// by the runtime's own xctest with XCTest from Xcode's platform, reports
/// what it reports on the real Simulator (fixtures/sim/xctest/
/// KernelTests.expected, normalized by scripts/xctest-normalize.py): nine
/// passes, the deliberate failure, exit status 1. It found getpagesize()
/// returning -1 (hw.pagesize read as an int).
#[test]
fn xctest_bundle_reports_what_the_simulator_reports() {
    let (Some(root), Some(xc), Some(plat)) = (
        env_dir("SABLE_SIM_ROOT"),
        env_dir("SABLE_SIM_XCTEST"),
        env_dir("SABLE_SIM_XCTEST_PLATFORM"),
    ) else {
        return skip("the runtime, KernelTests.xctest and Xcode's platform frameworks");
    };
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    // the bundle is read from the phone's own data directory (the sandbox
    // grants that, the runtime and the dyld paths it is given)
    let home = std::env::temp_dir().join(format!("sable-xctest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let ok = Command::new("cp")
        .arg("-R")
        .arg(xc.join("KernelTests.xctest"))
        .arg(&home)
        .status()
        .unwrap()
        .success();
    assert!(ok, "copy KernelTests.xctest");
    let out = Command::new(env!("CARGO_BIN_EXE_sable"))
        .arg("sim")
        .arg("--root")
        .arg(&root)
        .arg(root.join("Developer/usr/bin/xctest"))
        .arg(home.join("KernelTests.xctest"))
        .current_dir(&home)
        .env("SABLE_SIM_HOME", &home)
        .env(
            "SIMCTL_CHILD_DYLD_FRAMEWORK_PATH",
            format!(
                "{}:{}",
                plat.join("Library/Frameworks").display(),
                plat.join("Library/PrivateFrameworks").display()
            ),
        )
        .env("SIMCTL_CHILD_DYLD_LIBRARY_PATH", plat.join("usr/lib"))
        .output()
        .expect("run sable sim");
    let _ = std::fs::remove_dir_all(&home);
    let mut all = out.stdout.clone();
    all.extend_from_slice(&out.stderr);
    let mut norm = Command::new("python3")
        .arg(repo.join("scripts/xctest-normalize.py"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3");
    std::io::Write::write_all(&mut norm.stdin.take().unwrap(), &all).unwrap();
    let got = String::from_utf8(norm.wait_with_output().unwrap().stdout).unwrap();
    let expected = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/sim/xctest/KernelTests.expected"),
    )
    .unwrap();
    assert_eq!(
        got,
        expected,
        "xctest under Sable differs from the real Simulator (exit {:?}); stderr tail:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .rev()
            .take(15)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "xctest exits 1 for the deliberate failure"
    );
}

/// Mach rights between two Sable processes over the bridge (bridge.rs) as
/// between two processes on the real Simulator (bridge_tool.expected): the
/// peer, a daemon the broker starts, gives send rights back when it
/// deallocates them, so no-senders fires then and not when the connection
/// closes; two copies merge into one name; a right moved back keeps its
/// name; a destroyed port leaves a dead name with its notification;
/// receive rights move with the send rights left behind counted (and the
/// name gone when none are), and a proxy deallocated or destroyed here is
/// a sender gone over there. Four runs, each the Simulator's output.
#[test]
fn rights_cross_the_bridge_as_between_simulator_processes() {
    let Some((root, exe)) = tool("bridge_tool") else {
        return;
    };
    let expected = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/sim/bridge_tool.expected"),
    )
    .unwrap();
    let env = [
        ("SABLE_DAEMON_SERVICES", "com.sable.test.bridge".to_string()),
        (
            "SABLE_TEST_DAEMON",
            format!("bridgepeer:com.sable.test.bridge:{}", exe.display()),
        ),
    ];
    for run in 0..4 {
        let (code, out, err) = run_tool_env(&root, &exe, &[], &env, Duration::from_secs(120));
        assert!(
            code == Some(0),
            "bridge_tool run {run}: exit {code:?}\nstdout: {out}\nstderr:\n{err}"
        );
        assert_eq!(
            out, expected,
            "bridge_tool run {run}: differs from the real Simulator"
        );
    }
}

/// The runtime's own command-line tools (xmllint, tidy, truncate, defaults,
/// df, ...) print under Sable what they print on the real Simulator:
/// scripts/kernel-conformance.py against fixtures/conformance/sim.json
/// (recorded with `kernel-conformance.py oracle`). Divergences owned
/// elsewhere are listed as known: notifyd and cfprefsd are not run yet
/// (libsystem's daemon host), and the host's /etc/xml/catalog exists on
/// Linux but not on macOS (whether hidden host paths read as absent is a
/// sandbox decision).
#[test]
fn runtime_tools_print_what_the_simulator_prints() {
    let Some(root) = env_dir("SABLE_SIM_ROOT") else {
        return skip("the simulator runtime");
    };
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = repo.join("scripts/kernel-conformance.py");
    let out = std::env::temp_dir().join(format!("kc-sable-{}.json", std::process::id()));
    let run = Command::new("python3")
        .arg(&script)
        .args(["sable", "--sable", env!("CARGO_BIN_EXE_sable"), "--root"])
        .arg(&root)
        .arg("--out")
        .arg(&out)
        .output()
        .expect("python3");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let diff = Command::new("python3")
        .arg(&script)
        .arg("diff")
        .arg(repo.join("modules/sable/fixtures/conformance/sim.json"))
        .arg(&out)
        .args([
            "--show",
            "--known",
            "xmllint-missing,defaults-write-file,notifyutil-get,notifyutil-post",
        ])
        .output()
        .expect("python3");
    let _ = std::fs::remove_file(&out);
    assert!(
        diff.status.success(),
        "{}",
        String::from_utf8_lossy(&diff.stdout)
    );
}

/// Anonymous private memory (kB) of a process: what grows when the guest or
/// Sable leaks. File pages are left out: the runtime's are shared between
/// phones on a real host, but private to the only process on a test box.
fn anon_kb(pid: u32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    s.lines()
        .find(|l| l.starts_with("Anonymous:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// A SwiftUI app animating full screen for SABLE_SOAK_SECS keeps a flat
/// anonymous USS after a minute of warm-up: least-squares slope under
/// 16 kB/s and under 32 MB of growth. Before the workqueue fix it grew
/// 4.4 MB/s and lab boxes ran out of memory.
#[test]
fn animation_soak_keeps_memory_flat() {
    let Some(secs) = std::env::var("SABLE_SOAK_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    else {
        eprintln!("skipping: set SABLE_SOAK_SECS (600 for the 10-minute soak)");
        return;
    };
    let (Some(root), Some(apps), Some(dtype)) = (
        env_dir("SABLE_SIM_ROOT"),
        env_dir("SABLE_SIM_APPS"),
        env_dir("SABLE_SIM_DEVICE_TYPE"),
    ) else {
        return skip("the simulator runtime, apps and device type");
    };
    let agent = std::env::var_os("SABLE_SIM_AGENT").map(PathBuf::from);
    let Some(agent) = agent.filter(|a| a.is_file()) else {
        return skip("the agent");
    };
    let app = std::env::var("SABLE_SOAK_APP").unwrap_or_else(|_| "SandboxDemo".into());
    let exe = apps.join(format!("{app}.app")).join(&app);
    let dir = std::env::temp_dir().join(format!("sable-soak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("notify");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_sable"))
        .args(["sim", "--root"])
        .arg(&root)
        .arg("--device-type")
        .arg(&dtype)
        .arg("--agent")
        .arg(&agent)
        .arg("--frame-ring")
        .arg(dir.join("ring"))
        .arg("--frame-notify")
        .arg(&fifo)
        .arg(&exe)
        .env("SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION", "full")
        .env("SABLE_EXIT_AFTER", (secs + 120).to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            std::fs::File::create(dir.join("stderr")).unwrap(),
        ))
        .spawn()
        .expect("run sable sim");
    // drain frame notifications so the app never waits on them
    let f2 = fifo.clone();
    std::thread::spawn(move || {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open(f2) {
            let mut b = [0u8; 4096];
            while f.read(&mut b).is_ok_and(|n| n > 0) {}
        }
    });
    let warmup = 60;
    let start = Instant::now();
    let mut samples: Vec<(f64, f64)> = Vec::new();
    while start.elapsed() < Duration::from_secs(warmup + secs) {
        std::thread::sleep(Duration::from_secs(10));
        if let Ok(Some(st)) = child.try_wait() {
            let err = std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
            panic!("{app} exited ({st}) during the soak:\n{err}");
        }
        let t = start.elapsed().as_secs_f64();
        if t >= warmup as f64 {
            samples.push((t, anon_kb(child.id()).expect("smaps_rollup") as f64));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let err = std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !err.contains("guest signal"),
        "{app} faulted during the soak:\n{err}"
    );
    let n = samples.len() as f64;
    assert!(n >= 3.0, "too few samples");
    let (mt, mm) = (
        samples.iter().map(|s| s.0).sum::<f64>() / n,
        samples.iter().map(|s| s.1).sum::<f64>() / n,
    );
    let slope = samples.iter().map(|s| (s.0 - mt) * (s.1 - mm)).sum::<f64>()
        / samples.iter().map(|s| (s.0 - mt).powi(2)).sum::<f64>();
    let growth = samples.last().unwrap().1 - samples[0].1;
    eprintln!(
        "soak {app} {secs} s: anonymous USS {:.1} -> {:.1} MB, slope {slope:.1} kB/s",
        samples[0].1 / 1024.0,
        samples.last().unwrap().1 / 1024.0
    );
    assert!(
        slope < 16.0 && growth < 32.0 * 1024.0,
        "{app}: anonymous USS grows {slope:.1} kB/s ({:.1} MB over {secs} s)",
        growth / 1024.0
    );
}
