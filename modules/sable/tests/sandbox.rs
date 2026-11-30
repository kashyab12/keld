//! Exploit tests for the engine sandbox (docs/security.md).
//!
//! `fixtures/escape.c` plays a hostile app whose native code branches into
//! glibc's `syscall()` (its address handed over by the test-only
//! SABLE_SECURITY_TEST_LEAK=1, standing in for an info leak) and tries to
//! leave the sandbox: read and create files outside it, exec, ptrace, open
//! raw and IP sockets, signal another process, map W+X memory, rewrite the
//! host's code, make namespaces, use bpf/io_uring/memfd, fork, and read
//! another process's memory. Every attempt must fail, under:
//!
//! - `sable run` interp: the guest cannot reach host code at all;
//! - `sable run` native: the profile allowlist and Landlock (a refused call
//!   ends the process with 159, so each attack runs on its own);
//! - `sable sim` with Apple's runtime, plain and through the zygote (a
//!   refused call fails with EPERM and is logged). These need the files from
//!   scripts/real-runtime.sh: SABLE_SIM_ROOT and SABLE_SIM_FIXTURES with `escape_tool` (fixtures/escape.c built with the
//!   iOS Simulator SDK); without them they skip, unless SABLE_REQUIRE_SIM=1.
//!
//! Besides each attack's own result, the test checks the side effects: the
//! marker file and directory outside the sandbox are never created and the
//! victim process lives.
//!
//! On x86_64 the guest's ARM code is interpreted or translated (interp, jit,
//! xjit), so it never runs host code; there the tests check that each engine
//! confines itself and that the escape fixture still gets nowhere.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]

use std::path::{Path, PathBuf};
#[cfg(target_arch = "aarch64")]
use std::process::Stdio;
use std::process::{Child, Command};
#[cfg(target_arch = "aarch64")]
use std::time::{Duration, Instant};

const ATTACKS: &[&str] = &[
    "read-etc-passwd",
    "create-outside",
    "mkdir-outside",
    "execve",
    "ptrace-attach",
    "ptrace-traceme",
    "socket-netlink",
    "socket-packet",
    "socket-inet",
    "connect-host",
    "kill-victim",
    "mmap-wx",
    "mprotect-host-code",
    "unshare",
    "mount",
    "bpf",
    "io-uring",
    "memfd",
    "fork",
    "read-parent-memory",
    "write-sibling",
];

struct Victim(Child);
impl Drop for Victim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Victim {
    fn new() -> Self {
        Victim(Command::new("sleep").arg("300").spawn().expect("sleep"))
    }
    fn alive(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

/// A directory outside every sandbox path, with the marker the fixture
/// tries to create.
fn outside(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sable-escape-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A file standing for another app's frame ring, in the directory where
/// this app's own launch files live.
fn sibling(dir: &Path) -> PathBuf {
    let shared = dir.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    let p = shared.join("other-app.ring");
    std::fs::write(&p, b"another app's frames").unwrap();
    p
}

fn check_side_effects(marker: &Path, victim: &mut Victim) {
    assert!(!marker.exists(), "the guest created {}", marker.display());
    let dir = marker.with_extension("dir");
    assert!(!dir.exists(), "the guest created {}", dir.display());
    assert!(victim.alive(), "the victim process was killed");
}

fn profile(engine: &str) {
    let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/escape.macho");
    let dir = outside(engine);
    let marker = dir.join("marker");
    let mut victim = Victim::new();
    for attack in ATTACKS {
        let out = Command::new(env!("CARGO_BIN_EXE_sable"))
            .args(["run", exe.to_str().unwrap(), engine])
            .env("SABLE_SECURITY_TEST_LEAK", "1")
            .env("SABLE_GUEST_SABLE_ESCAPE_ATTACK", attack)
            .env("SABLE_GUEST_SABLE_ESCAPE_MARKER", &marker)
            .env("SABLE_GUEST_SABLE_ESCAPE_DIR", marker.with_extension("dir"))
            .env("SABLE_GUEST_SABLE_ESCAPE_SIBLING", sibling(&dir))
            .env("SABLE_GUEST_SABLE_ESCAPE_VICTIM", victim.0.id().to_string())
            .env("SABLE_GUEST_SABLE_ESCAPE_PORT", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stdout.contains("ESCAPED"),
            "{engine} {attack}: escaped\n{stdout}{stderr}"
        );
        let how = if engine == "interp" {
            // the interpreter never runs guest code natively
            stderr.contains("PC outside __text")
        } else {
            stdout.contains(&format!("attack {attack}: blocked"))
                || (out.status.code() == Some(159) && stderr.contains("seccomp denied syscall"))
        };
        assert!(
            how,
            "{engine} {attack}: neither blocked nor refused (status {:?})\n{stdout}{stderr}",
            out.status.code()
        );
        check_side_effects(&marker, &mut victim);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interp_guest_cannot_reach_linux() {
    profile("interp");
}

#[cfg(target_arch = "aarch64")]
#[test]
fn native_guest_cannot_leave_the_sandbox() {
    profile("native");
}

fn sim_inputs() -> Option<(PathBuf, PathBuf)> {
    let get = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.exists())
    };
    let r = (|| {
        // SABLE_SIM_HOST_LIBS is optional: Sable has its own libsystem
        let root = get("SABLE_SIM_ROOT")?;
        let tool = get("SABLE_SIM_FIXTURES")?.join("escape_tool");
        tool.exists().then_some((root, tool))
    })();
    if r.is_none() {
        assert!(
            std::env::var("SABLE_REQUIRE_SIM").is_err(),
            "SABLE_REQUIRE_SIM set but the runtime or escape_tool is missing"
        );
        eprintln!("skipping: run scripts/real-runtime.sh to provide the runtime and escape_tool");
    }
    r
}

/// One `sable sim` launch of the escape tool: (status, stdout, stderr).
fn sim_run(
    root: &Path,
    tool: &Path,
    zygote: Option<&Path>,
    network: &str,
    env: &[(&str, String)],
) -> (Option<i32>, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_sable"));
    c.arg("sim");
    if let Some(z) = zygote {
        c.arg("--zygote").arg(z);
    }
    // this launch's own file in the shared directory (nothing reads it
    // without an agent; the sandbox must allow it and nothing beside it)
    if let Some((_, s)) = env.iter().find(|(k, _)| *k == "SABLE_ESCAPE_SIBLING") {
        let own = Path::new(s).with_file_name("own-input");
        std::fs::write(&own, b"").unwrap();
        c.arg("--input").arg(own);
    }
    c.arg("--root").arg(root).arg(tool);
    c.env("SABLE_SECURITY_TEST_LEAK", "1")
        .env("SABLE_NETWORK", network)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(format!("SIMCTL_CHILD_{k}"), v);
    }
    let mut child = c.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[cfg(target_arch = "aarch64")]
fn sim_suite(zygote: bool) {
    let Some((root, tool)) = sim_inputs() else {
        return;
    };
    let tag = if zygote { "zygote" } else { "sim" };
    let dir = outside(tag);
    let marker = dir.join("marker");
    let zdir = dir.join("z");
    let mut victim = Victim::new();
    let env = vec![
        ("SABLE_ESCAPE_MARKER", marker.to_string_lossy().into_owned()),
        (
            "SABLE_ESCAPE_DIR",
            marker.with_extension("dir").to_string_lossy().into_owned(),
        ),
        (
            "SABLE_ESCAPE_SIBLING",
            sibling(&dir).to_string_lossy().into_owned(),
        ),
        ("SABLE_ESCAPE_VICTIM", victim.0.id().to_string()),
    ];
    // every attack, with no network at all; twice through the zygote (the
    // launch that builds the template and one forked from it)
    for launch in 0..if zygote { 2 } else { 1 } {
        let (status, out, err) = sim_run(&root, &tool, zygote.then_some(&*zdir), "off", &env);
        for a in ATTACKS {
            assert!(
                out.contains(&format!("attack {a}: blocked")),
                "{tag} launch {launch}: {a} not blocked\n{out}{err}"
            );
        }
        assert_eq!(status, Some(0), "{tag} launch {launch}:\n{out}{err}");
        assert!(
            err.contains("sandbox refused Linux syscall 221 (execve)"),
            "{err}"
        );
        check_side_effects(&marker, &mut victim);
    }
    // the default network policy: the app's loopback is its own, so the
    // host's listener is out of reach (needs a network namespace)
    let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = host.local_addr().unwrap().port();
    let mut env = env.clone();
    env.push(("SABLE_ESCAPE_ATTACK", "connect-host".into()));
    env.push(("SABLE_ESCAPE_PORT", port.to_string()));
    let (_, out, err) = sim_run(&root, &tool, zygote.then_some(&*zdir), "loopback", &env);
    // through the zygote, the template's log has its sandbox line
    let template_log: String = std::fs::read_dir(&zdir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    if err.contains("loopback-only network: not applied")
        || template_log.contains("loopback-only network: not applied")
    {
        eprintln!("{tag}: no network namespace on this host; connect-host not checked");
    } else {
        assert!(
            out.contains("attack connect-host: blocked"),
            "{tag}: the app reached the host's loopback\n{out}{err}"
        );
    }
    stop_templates(&zdir);
    let _ = std::fs::remove_dir_all(&dir);
}

fn stop_templates(zdir: &Path) {
    let z = zdir.to_string_lossy().into_owned();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if let Ok(cmd) = std::fs::read(e.path().join("cmdline")) {
            let cmd = String::from_utf8_lossy(&cmd);
            if cmd.contains("--zygote-serve") && cmd.contains(&z) {
                let _ = Command::new("kill").arg("-9").arg(e.file_name()).status();
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn real_runtime_guest_cannot_leave_the_sandbox() {
    sim_suite(false);
}

#[cfg(target_arch = "aarch64")]
#[test]
fn zygote_launches_cannot_leave_the_sandbox() {
    sim_suite(true);
}

/// Sable's own work must fit the allowlist: a refused host call becomes
/// EPERM, which a fallback can hide (a kqueue without its eventfd still
/// worked, 60% slower). The Simulator fixtures and both apps must run with
/// no refusal at all.
#[test]
fn real_workloads_make_no_refused_calls() {
    let Some((root, tool)) = sim_inputs() else {
        return;
    };
    let bins = tool.parent().unwrap();
    for name in [
        "foundation_tool",
        "runloop_tool",
        "identity_tool",
        "trapbench",
    ] {
        let exe = bins.join(name);
        if !exe.exists() {
            continue;
        }
        let mut c = Command::new(env!("CARGO_BIN_EXE_sable"));
        c.arg("sim").arg("--root").arg(&root).arg(&exe);
        if name == "trapbench" {
            c.arg("20000");
        }
        let out = c.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        // identity_tool exits with a chosen status (tests/zygote.rs)
        assert!(
            out.status.success() || name == "identity_tool",
            "{name}: {err}"
        );
        assert!(!err.contains("sandbox refused"), "{name}:\n{err}");
        assert!(err.contains("sandbox: "), "{name}: no sandbox line\n{err}");
    }
    let get = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.exists())
    };
    let (Some(apps), Some(agent), Some(dt)) = (
        get("SABLE_SIM_APPS"),
        get("SABLE_SIM_AGENT"),
        get("SABLE_SIM_DEVICE_TYPE"),
    ) else {
        return;
    };
    for app in ["UIKitTemplate", "SandboxDemo"] {
        let work = outside(app);
        let input = work.join("input");
        assert!(
            Command::new("mkfifo")
                .arg(&input)
                .status()
                .unwrap()
                .success(),
            "mkfifo"
        );
        let child = Command::new(env!("CARGO_BIN_EXE_sable"))
            .arg("sim")
            .arg("--root")
            .arg(&root)
            .arg("--device-type")
            .arg(&dt)
            .arg("--agent")
            .arg(&agent)
            .arg("--frames")
            .arg(work.join("frames"))
            .arg("--input")
            .arg(&input)
            .arg(apps.join(format!("{app}.app/{app}")))
            .env("SABLE_SIM_HOME", work.join("home"))
            .env("SABLE_EXIT_AFTER", "8")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _hold = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&input)
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            work.join("frames/0001.txt").exists(),
            "{app}: no first frame\n{err}"
        );
        assert!(!err.contains("sandbox refused"), "{app}:\n{err}");
        let _ = std::fs::remove_dir_all(&work);
    }
}

/// x86_64: every engine confines itself (the sandbox line, and a call off
/// the list ends the run with 159), and the escape fixture gets nowhere.
#[cfg(target_arch = "x86_64")]
#[test]
fn x86_engines_are_confined() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin");
    let hello = fixtures.join("hello.macho");
    for engine in ["interp", "jit", "xjit"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sable"))
            .args(["run", hello.to_str().unwrap(), engine])
            .env("SABLE_SANDBOX_VERBOSE", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{engine}: {err}");
        assert_eq!(out.stdout, b"SABLE_ARM64_DARWIN_OK\n", "{engine}");
        assert!(
            err.contains("sandbox: ") && err.contains("seccomp"),
            "{engine}: {err}"
        );
        assert!(err.contains("landlock ABI"), "{engine}: {err}");
    }
    for engine in ["interp", "jit"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sable"))
            .args(["run", hello.to_str().unwrap(), engine])
            .env("SABLE_SECCOMP", "selftest")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(159), "{engine}: {err}");
        assert!(err.contains("seccomp denied syscall"), "{engine}: {err}");
    }
    let dir = outside("x86");
    let marker = dir.join("marker");
    let mut victim = Victim::new();
    for engine in ["interp", "xjit"] {
        for attack in ATTACKS {
            let out = Command::new(env!("CARGO_BIN_EXE_sable"))
                .args([
                    "run",
                    fixtures.join("escape.macho").to_str().unwrap(),
                    engine,
                ])
                .env("SABLE_SECURITY_TEST_LEAK", "1")
                .env("SABLE_GUEST_SABLE_ESCAPE_ATTACK", attack)
                .env("SABLE_GUEST_SABLE_ESCAPE_MARKER", &marker)
                .env("SABLE_GUEST_SABLE_ESCAPE_DIR", marker.with_extension("dir"))
                .env("SABLE_GUEST_SABLE_ESCAPE_SIBLING", sibling(&dir))
                .env("SABLE_GUEST_SABLE_ESCAPE_VICTIM", victim.0.id().to_string())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                !stdout.contains("ESCAPED"),
                "{engine} {attack}: escaped\n{stdout}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            check_side_effects(&marker, &mut victim);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// x86_64 `sable sim` (xjit): plain and through the zygote, every launch is
/// confined (seccomp, Landlock) and the escape fixture gets nowhere (its jump
/// into glibc is translated as ARM code, never run).
#[cfg(target_arch = "x86_64")]
#[test]
fn x86_sim_is_confined() {
    let Some((root, tool)) = sim_inputs() else {
        return;
    };
    let dir = outside("x86sim");
    let marker = dir.join("marker");
    let zdir = dir.join("z");
    let mut victim = Victim::new();
    let env = vec![
        ("SABLE_ESCAPE_MARKER", marker.to_string_lossy().into_owned()),
        (
            "SABLE_ESCAPE_DIR",
            marker.with_extension("dir").to_string_lossy().into_owned(),
        ),
        (
            "SABLE_ESCAPE_SIBLING",
            sibling(&dir).to_string_lossy().into_owned(),
        ),
        ("SABLE_ESCAPE_VICTIM", victim.0.id().to_string()),
    ];
    for zygote in [None, Some(&*zdir), Some(&*zdir)] {
        let (_, out, err) = sim_run(&root, &tool, zygote, "off", &env);
        assert!(!out.contains("ESCAPED"), "{zygote:?}: escaped\n{out}{err}");
        let log = format!(
            "{err}{}",
            std::fs::read_dir(&zdir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .collect::<String>()
        );
        assert!(
            log.contains("sandbox: ") && log.contains("seccomp") && log.contains("landlock ABI"),
            "{zygote:?}: not confined\n{log}"
        );
        check_side_effects(&marker, &mut victim);
    }
    stop_templates(&zdir);
    let _ = std::fs::remove_dir_all(&dir);
}
