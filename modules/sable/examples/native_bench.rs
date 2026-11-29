//! Native vs interpreter wall time for one guest program (ARM64 Linux).
//! Each sample is one complete run from a reused Prepared (mapping, rewriting
//! and decoding are excluded; writable state is reset per run). The outcomes
//! must match except for the instruction budget counter.
//!
//! usage: native_bench MAIN [--main] [--lib DYLIB]... [--samples N]
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn main() {
    use sable::{
        engine::{Engine, Prepared},
        macho::Image,
    };
    use std::time::Instant;
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("MAIN");
    let (mut libs, mut main_entry, mut samples) = (Vec::new(), false, 21usize);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--main" => main_entry = true,
            "--lib" => libs.push(std::fs::read(args.next().unwrap()).unwrap()),
            "--samples" => samples = args.next().unwrap().parse().unwrap(),
            _ => panic!("unknown argument {a}"),
        }
    }
    let raw = std::fs::read(&path).unwrap();
    let libs: Vec<_> = libs.iter().map(Vec::as_slice).collect();
    let image = if main_entry {
        Image::link_main(&raw, &libs)
    } else {
        Image::link(&raw, &libs)
    }
    .unwrap();
    let budget = 1_000_000_000;
    let median = |engine: Engine| {
        let prepared = Prepared::with_engine(&image, engine).unwrap();
        let first = prepared.run(budget).unwrap();
        let mut t: Vec<f64> = (0..samples)
            .map(|_| {
                let started = Instant::now();
                let o = prepared.run(budget).unwrap();
                let s = started.elapsed().as_secs_f64();
                assert_eq!(o.stdout, first.stdout);
                s
            })
            .collect();
        t.sort_by(f64::total_cmp);
        (first, t[t.len() / 2])
    };
    let (interp, interp_s) = median(Engine::Interp);
    let (mut native, native_s) = median(Engine::Native);
    let mut sites = std::collections::BTreeMap::new();
    for (_, why) in Prepared::with_engine(&image, Engine::Native)
        .unwrap()
        .native()
        .unwrap()
        .sites()
    {
        *sites.entry(format!("{why:?}")).or_insert(0) += 1;
    }
    let instructions = budget - interp.cpu.remaining;
    native.cpu.remaining = interp.cpu.remaining;
    assert_eq!(native, interp, "native outcome differs from interp");
    println!(
        "{{\"program\":{path:?},\"samples\":{samples},\"interp_instructions\":{instructions},\"equal_outcome\":true,\"interp_ms\":{:.4},\"native_ms\":{:.4},\"speedup\":{:.1},\"trap_sites\":{{{}}}}}",
        interp_s * 1e3,
        native_s * 1e3,
        interp_s / native_s,
        sites
            .iter()
            .map(|(k, v)| format!("\"{k}\":{v}"))
            .collect::<Vec<_>>()
            .join(",")
    );
}
#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
fn main() {
    eprintln!("native_bench requires an ARM64 Linux host");
}
