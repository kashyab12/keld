//! Unmodified iOS Simulator binaries under Sable's Darwin personality, with
//! Apple's own runtime. Each fixture's stdout must equal what the real
//! Simulator printed (fixtures/sim/*.expected, captured with simctl spawn).
//!
//! Apple's runtime and SDK-built binaries are never in the repository, so the
//! test only runs when scripts/real-runtime.sh provides them:
//!   SABLE_SIM_ROOT      the simulator RuntimeRoot (mounted read-only)
//!   SABLE_SIM_FIXTURES  directory with the fixture binaries built by the script
//!   SABLE_SIM_HOST_LIBS directory with the host libsystem_{kernel,platform,pthread}
//! Set SABLE_REQUIRE_SIM=1 to fail instead of skipping when they are absent.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]

use std::path::PathBuf;
use std::process::Command;

const FIXTURES: &[&str] = &["foundation_tool", "runloop_tool", "libsystem_probe"];

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

#[test]
fn simulator_binaries_match_the_real_simulator() {
    let (Some(root), Some(bins), Some(_libs)) = (
        env_dir("SABLE_SIM_ROOT"),
        env_dir("SABLE_SIM_FIXTURES"),
        env_dir("SABLE_SIM_HOST_LIBS"),
    ) else {
        assert!(
            std::env::var("SABLE_REQUIRE_SIM").is_err(),
            "SABLE_REQUIRE_SIM set but the simulator inputs are missing"
        );
        eprintln!(
            "skipping: run scripts/real-runtime.sh to provide the simulator runtime and fixtures"
        );
        return;
    };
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
