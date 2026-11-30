//! SABLE_TRAP=direct (darwin/direct.rs): guest `svc`s rewritten into branches
//! to islands that call Sable without a signal. The Simulator fixtures must
//! print exactly what they print on the trap path (and on the real
//! Simulator), and their sites must really take the direct path. Needs the
//! inputs of tests/real_runtime.rs (SABLE_SIM_ROOT, SABLE_SIM_FIXTURES); skips
//! without them unless SABLE_REQUIRE_SIM=1.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]

use std::path::PathBuf;
use std::process::Command;

fn get(k: &str) -> Option<PathBuf> {
    std::env::var_os(k)
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

#[test]
fn fixtures_print_the_same_through_direct_calls() {
    let (Some(root), Some(bins)) = (get("SABLE_SIM_ROOT"), get("SABLE_SIM_FIXTURES")) else {
        assert!(
            std::env::var("SABLE_REQUIRE_SIM").is_err(),
            "SABLE_REQUIRE_SIM set but the runtime or fixtures are missing"
        );
        return;
    };
    let expected = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/sim");
    for name in ["foundation_tool", "runloop_tool", "libsystem_probe"] {
        let exe = bins.join(name);
        let want = expected.join(format!("{name}.expected"));
        if !exe.exists() || !want.exists() {
            continue;
        }
        let out = Command::new(env!("CARGO_BIN_EXE_sable"))
            .arg("sim")
            .arg("--root")
            .arg(&root)
            .arg(&exe)
            .env("SABLE_TRAP", "direct")
            .env("SABLE_TIMING", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: {err}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            std::fs::read_to_string(&want).unwrap(),
            "{name}: output differs through direct calls"
        );
        let rewritten: u64 = err
            .split("direct calls: ")
            .nth(1)
            .and_then(|s| s.split(' ').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        assert!(
            rewritten > 100,
            "{name}: only {rewritten} sites rewritten\n{err}"
        );
    }
}
