//! Host resident memory stays flat across 1,000,000 guest alloc/free cycles.
//! Its own test binary (one test) so no other test shares the process.
use sable::{engine::Prepared, macho::Image};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Current resident set size of this process, in bytes.
#[cfg(target_os = "linux")]
fn rss() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    let pages: u64 = statm.split_whitespace().nth(1).unwrap().parse().unwrap();
    pages * 4096
}
#[cfg(target_os = "macos")]
fn rss() -> u64 {
    // mach_task_basic_info: virtual_size, resident_size, resident_size_max, ...
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(task: u32, flavor: i32, info: *mut u64, count: *mut u32) -> i32;
    }
    let mut info = [0u64; 6];
    let mut count = 12u32;
    // SAFETY: MACH_TASK_BASIC_INFO (20) writes at most `count` 32-bit words.
    let status = unsafe { task_info(mach_task_self_, 20, info.as_mut_ptr(), &mut count) };
    assert_eq!(status, 0);
    info[1]
}

#[test]
fn one_million_cycles_keep_host_rss_flat() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/bin/firstframe/");
    let read = |n: &str| std::fs::read(format!("{dir}{n}")).unwrap();
    let libs = [read("libobjc.dylib"), read("libSystem.dylib")];
    let image = Image::link_main(
        &read("churn-1000000.macho"),
        &libs.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    )
    .unwrap();
    #[cfg_attr(
        not(all(target_os = "linux", target_arch = "x86_64")),
        allow(unused_mut)
    )]
    let mut engines = vec![("interp", Prepared::new(&image, false).unwrap())];
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    for native in [false, true] {
        engines.push((
            if native { "jit-native" } else { "jit-table" },
            Prepared::new_with_dispatch(&image, native).unwrap(),
        ));
    }
    for (name, prepared) in &engines {
        // Warm-up run: first-touch of the arena, ledger and code caches.
        prepared.run(200_000_000).unwrap();
        let before = rss();
        let done = Arc::new(AtomicBool::new(false));
        let sampler = {
            let done = done.clone();
            std::thread::spawn(move || {
                let mut samples = Vec::new();
                while !done.load(Ordering::Relaxed) {
                    samples.push(rss());
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                samples
            })
        };
        let outcome = prepared.run(200_000_000).unwrap();
        done.store(true, Ordering::Relaxed);
        let samples = sampler.join().unwrap();
        assert_eq!(outcome.stdout, b"CHURN OK\n");
        assert_eq!(outcome.memory.live_instances(), 0);
        let peak = samples.iter().copied().max().unwrap_or(before).max(rss());
        let low = samples.iter().copied().min().unwrap_or(before);
        let after = rss();
        drop(outcome);
        eprintln!(
            "{name}: rss before {} KiB, during min {} KiB max {} KiB ({} samples), after {} KiB",
            before / 1024,
            low / 1024,
            peak / 1024,
            samples.len(),
            after / 1024
        );
        // A run maps its arena and guest memory (a few MiB) once; a leak per cycle
        // would grow by at least a byte per cycle, i.e. about 1 MiB here.
        assert!(
            peak < before + 1024 * 1024 + 8 * 1024 * 1024,
            "{name}: {before} -> {peak}"
        );
        // Within the run itself: once warm, the peak of the later half grows by
        // less than 1 MiB over the peak of the earlier half. Compare peaks, not
        // min..max: the host may reclaim or compress pages mid-run (macOS under
        // memory pressure), which lowers the minimum without any leak.
        let warm = &samples[samples.len().min(2)..];
        let (early, late) = warm.split_at(warm.len() / 2);
        if let (Some(&e), Some(&l)) = (early.iter().max(), late.iter().max()) {
            assert!(
                l.saturating_sub(e) < 1024 * 1024,
                "{name}: early peak {e}, late peak {l}"
            );
        }
    }
}
