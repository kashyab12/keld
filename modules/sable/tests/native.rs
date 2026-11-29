//! Native-vs-interpreter parity on ARM64 Linux. The interpreter is the reference:
//! for every committed fixture, native execution must produce the same stdout,
//! stderr, exit status, syscall count, final registers (X, SP, PC, NZCV, V,
//! FPCR, FPSR) and final guest memory, including the ownership and object
//! ledgers (live-object state). Only the instruction budget counter differs:
//! native mode does not count instructions (see `native` module docs).
//!
//! FirstFrame always runs from the committed SDK-free LLVM build in
//! fixtures/bin/firstframe. SABLE_FIRSTFRAME_DIR adds a directory produced by
//! scripts/build-firstframe.sh (SDK builds stay local and are never committed);
//! with SABLE_REQUIRE_FIRSTFRAME=1 a missing variable fails instead of skipping.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]
use sable::{
    engine::{Engine, Outcome, Prepared},
    macho::{Image, Segment},
    native::scan::Why,
    ui::{Event, Host, sha256},
};
use std::path::{Path, PathBuf};

const BUDGET: u64 = 200_000_000;

/// Equal in everything but the budget counter.
fn same(a: &Outcome, b: &Outcome) -> bool {
    let (mut x, mut y) = (a.cpu.clone(), b.cpu.clone());
    x.remaining = 0;
    y.remaining = 0;
    x == y
        && a.stdout == b.stdout
        && a.stderr == b.stderr
        && a.exit == b.exit
        && a.syscalls == b.syscalls
        && a.memory == b.memory
}

fn fixtures() -> Vec<(PathBuf, Vec<PathBuf>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin");
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        let libs: Vec<_> = entries
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "dylib"))
            .cloned()
            .collect();
        for path in entries {
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "macho") {
                found.push((path, libs.clone()));
            }
        }
    }
    found.sort();
    found
}

fn link(main: &Path, libs: &[PathBuf]) -> Image {
    let raw = std::fs::read(main).unwrap();
    let libs: Vec<_> = libs.iter().map(|l| std::fs::read(l).unwrap()).collect();
    let libs: Vec<_> = libs.iter().map(Vec::as_slice).collect();
    let text = main.to_string_lossy();
    if text.contains("/fp/") || text.contains("/ownership/") || text.contains("/firstframe/") {
        Image::link_main(&raw, &libs).unwrap()
    } else {
        Image::link(&raw, &libs).unwrap()
    }
}

fn compare(image: &Image, name: &str) -> Option<Outcome> {
    let reference = Prepared::new(image, false).and_then(|p| p.run(BUDGET));
    let native = Prepared::with_engine(image, Engine::Native).unwrap();
    // Two runs from one Prepared: writable state must reset between runs.
    for _ in 0..2 {
        let got = native.run(BUDGET);
        match (&reference, got) {
            (Ok(a), Ok(b)) => assert!(same(a, &b), "{name}: native outcome differs from interp"),
            (Err(_), Err(_)) => {}
            (a, b) => panic!(
                "{name}: interp {:?} vs native {:?}",
                a.as_ref().err(),
                b.err()
            ),
        }
    }
    reference.ok()
}

#[test]
fn every_committed_fixture_matches_the_interpreter() {
    let mut ok = 0;
    for (main, libs) in fixtures() {
        let name = main.display().to_string();
        let image = link(&main, &libs);
        if let Some(outcome) = compare(&image, &name) {
            ok += 1;
            if name.ends_with("hello.macho") {
                assert_eq!(outcome.stdout, b"SABLE_ARM64_DARWIN_OK\n");
            }
        }
    }
    assert!(ok > 150, "only {ok} fixtures ran");
}

#[test]
fn hfa_output_is_byte_exact() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let expected = std::fs::read(dir.join("fp/hfa-expected.txt")).unwrap();
    for opt in ["O0", "Os"] {
        let image = link(
            &dir.join(format!("bin/fp/hfa-{opt}.macho")),
            &[dir.join("bin/fp/libsable_system.dylib")],
        );
        let outcome = compare(&image, opt).unwrap();
        assert_eq!(outcome.stdout, expected);
        assert_eq!(outcome.exit, 0);
    }
}

#[test]
fn lifecycle_nested_deallocs_and_arena_churn_match_through_the_continuation_stack() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/firstframe");
    let libs = [
        "UIKit.dylib",
        "Foundation.dylib",
        "libobjc.dylib",
        "libSystem.dylib",
    ]
    .map(|n| dir.join(n));
    for app in ["lifecycle.macho", "churn-1000000.macho"] {
        let image = link(&dir.join(app), &libs);
        let outcome = compare(&image, app).expect(app);
        assert_eq!(outcome.exit, 0, "{app}");
        assert_eq!(outcome.memory.live_instances(), 0, "{app}");
    }
}

#[test]
fn ownership_fixtures_end_with_identical_live_object_state() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/ownership");
    for format in ["absolute", "compact"] {
        for mode in ["legacy", "chained"] {
            for client in ["client", "observer"] {
                let d = dir.join(format).join(mode);
                let libs = [
                    "CoreFoundation.dylib",
                    "Foundation.dylib",
                    "libsable_objc.dylib",
                    "libsable_system.dylib",
                ]
                .map(|n| d.join(n));
                let image = link(&d.join(format!("{client}.macho")), &libs);
                let outcome = compare(&image, client).unwrap();
                assert_eq!(outcome.exit, 0);
            }
        }
    }
}

fn words(address: u64, words: &[u32]) -> Image {
    Image {
        segments: vec![
            Segment {
                address,
                bytes: words
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect::<Vec<_>>()
                    .into(),
                protection: 5,
            },
            Segment {
                address: address + 0x10_0000,
                bytes: vec![7; 64].into(),
                protection: 1,
            },
        ],
        entry: address,
        text: (address, words.len() as u64 * 4),
        extra_text: Vec::new(),
        platform: 7,
        tls: Vec::new(),
        objc: None,
        startup: None,
    }
}
fn movz(dst: u32, value: u32, shift: u32) -> u32 {
    0xd280_0000 | shift << 21 | value << 5 | dst
}

#[test]
fn x18_flags_and_registers_round_trip_through_traps() {
    const A: u64 = 0x1_2000_0000;
    // x18 is the platform register: guest reads and writes see the interpreter's
    // shadow value while the host keeps its context pointer there.
    let program = [
        movz(18, 0x1234, 0), // trapped (x18)
        0x9100_0640,         // add x0, x18, #1 (trapped)
        0xf100_041f,         // cmp x0, #1: NZCV must survive the next trap
        movz(1, 0x55, 0),
        0x1e6e_1008,     // fmov d8, #1.0: V state must survive the next trap
        movz(16, 20, 0), // getpid
        0xd400_1001,     // svc #0x80
        0x9a9f_17e2,     // cset x2, eq (reads NZCV after the trap)
        movz(0, 3, 0),
        movz(16, 1, 0),
        0xd400_1001, // svc #0x80: exit(3)
    ];
    let image = words(A, &program);
    let reference = Prepared::new(&image, false).unwrap().run(1000).unwrap();
    assert_eq!(reference.exit, 3);
    assert_eq!(reference.cpu.x[18], 0x1234);
    let native = Prepared::with_engine(&image, Engine::Native).unwrap();
    let sites: Vec<_> = native.native().unwrap().sites().to_vec();
    assert!(sites.contains(&(A, Why::X18)));
    assert!(sites.contains(&(A + 4, Why::X18)));
    assert!(sites.iter().any(|s| s.1 == Why::Svc));
    let got = native.run(1000).unwrap();
    assert!(same(&got, &reference), "{got:?} vs {reference:?}");
}

#[test]
fn faults_and_unsupported_words_reject_like_the_interpreter() {
    const A: u64 = 0x1_3000_0000;
    let ro = A + 0x10_0000;
    // Store to read-only data: precise PC, nothing written.
    let store = [
        movz(9, (ro & 0xffff) as u32, 0),
        0xf2a0_0009 | (((ro >> 16) & 0xffff) as u32) << 5, // movk x9, #.., lsl 16
        0xf2c0_0009 | (((ro >> 32) & 0xffff) as u32) << 5, // movk x9, #.., lsl 32
        0xf900_013f,                                       // str xzr, [x9]
    ];
    let image = words(A, &store);
    let native = Prepared::with_engine(&image, Engine::Native).unwrap();
    let err = native.run(1000).unwrap_err();
    assert!(err.contains("fault at PC 0x13000000c"), "{err}");
    assert!(Prepared::new(&image, false).unwrap().run(1000).is_err());
    drop(native); // one native guest per process at a time
    // MRS TPIDRRO_EL0 (Darwin TLS) and LDXR are outside the reference subset.
    for word in [0xd53b_d060, 0xc85f_7c00] {
        let image = words(A, &[movz(0, 1, 0), word]);
        let native = Prepared::with_engine(&image, Engine::Native).unwrap();
        assert!(
            native
                .native()
                .unwrap()
                .sites()
                .contains(&(A + 4, Why::Unsupported))
        );
        let interp = Prepared::new(&image, false).unwrap().run(1000).unwrap_err();
        assert_eq!(native.run(1000).unwrap_err(), interp);
    }
}

#[test]
fn cpu_time_limit_preempts_a_guest_loop() {
    const A: u64 = 0x1_4000_0000;
    let image = words(A, &[0x9100_0400, 0x17ff_ffff]); // add x0,x0,#1; b .-4
    let native = Prepared::with_engine(&image, Engine::Native).unwrap();
    let started = std::time::Instant::now();
    let err = native.run(6_000_000).unwrap_err(); // 60 ms of CPU time
    assert!(err.contains("budget exhausted"), "{err}");
    assert!(started.elapsed().as_millis() < 2000);
}

#[test]
fn seccomp_filter_kills_disallowed_syscalls() {
    let hello = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/hello.macho");
    let run = |mode: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_sable"))
            .args(["run", hello.to_str().unwrap(), "native"])
            .env("SABLE_SECCOMP", mode)
            .output()
            .unwrap()
    };
    let ok = run("on");
    assert_eq!(ok.status.code(), Some(0));
    assert_eq!(ok.stdout, b"SABLE_ARM64_DARWIN_OK\n");
    let denied = run("selftest");
    assert_eq!(denied.status.code(), Some(159));
    let stderr = String::from_utf8_lossy(&denied.stderr);
    assert!(stderr.contains("seccomp denied syscall 34"), "{stderr}");
}

struct Scripted {
    events: std::collections::VecDeque<Event>,
    frames: Vec<[u8; 32]>,
}
impl Host for Scripted {
    fn scene_delegate(&mut self) -> sable::Result<String> {
        Ok("SceneDelegate".into())
    }
    fn present(&mut self, pixels: &[u8]) -> sable::Result<()> {
        self.frames.push(sha256(pixels));
        Ok(())
    }
    fn wait_event(&mut self) -> sable::Result<Event> {
        self.events.pop_front().ok_or_else(|| "script".into())
    }
}

#[test]
fn committed_firstframe_frames_and_final_state_match_the_interpreter() {
    firstframe(&Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/firstframe"));
}

#[test]
fn local_firstframe_builds_match_the_interpreter() {
    let Some(dir) = std::env::var_os("SABLE_FIRSTFRAME_DIR").map(PathBuf::from) else {
        assert!(
            std::env::var("SABLE_REQUIRE_FIRSTFRAME").is_err(),
            "SABLE_FIRSTFRAME_DIR unset"
        );
        eprintln!("skipping local FirstFrame builds: SABLE_FIRSTFRAME_DIR unset");
        return;
    };
    firstframe(&dir);
}

fn firstframe(dir: &Path) {
    let libs = [
        "UIKit.dylib",
        "Foundation.dylib",
        "libobjc.dylib",
        "libSystem.dylib",
    ]
    .map(|n| dir.join(n));
    let mut apps = 0;
    for app in [
        "FirstFrame-Os",
        "FirstFrame-O0",
        "FirstFrame-Os-llvm",
        "FirstFrame-O0-llvm",
    ] {
        if !dir.join(app).exists() {
            continue;
        }
        apps += 1;
        let raw = std::fs::read(dir.join(app)).unwrap();
        let libs: Vec<_> = libs.iter().map(|l| std::fs::read(l).unwrap()).collect();
        let image =
            Image::link_main(&raw, &libs.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap();
        let script = || {
            let mut events: std::collections::VecDeque<_> = (0..12)
                .map(|n| Event::TouchBegan {
                    x: if n % 2 == 0 { 40.0 } else { 350.0 },
                    y: 400.0,
                })
                .collect();
            events.push_back(Event::Quit);
            Scripted {
                events,
                frames: Vec::new(),
            }
        };
        let mut a = script();
        let reference = Prepared::new(&image, false)
            .unwrap()
            .run_ui(1_000_000_000, &mut a)
            .unwrap();
        let native = Prepared::with_engine(&image, Engine::Native).unwrap();
        for _ in 0..2 {
            let mut b = script();
            let got = native.run_ui(1_000_000_000, &mut b).unwrap();
            assert_eq!(a.frames.len(), 13, "{app}");
            assert_eq!(b.frames, a.frames, "{app}: frame hashes");
            assert!(same(&got, &reference), "{app}: final state");
        }
    }
    assert!(apps > 0, "no FirstFrame build in {}", dir.display());
}
