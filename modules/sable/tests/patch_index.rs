//! `sable sim --index-patches`: the per-file index of thread-register reads
//! that `sable runtime import` builds so launches need not scan the shared
//! cache text (darwin/mem.rs).
#![cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]

use std::process::Command;

#[test]
fn the_index_lists_every_thread_register_read_across_pieces() {
    let dir = std::env::temp_dir().join(format!("sable-patch-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 130 MB: three 64 MB pieces, the last one short
    let size = 130usize << 20;
    let mut data = vec![0u8; size];
    let want: Vec<u64> = vec![
        0,
        4,
        0x1234,
        (64 << 20) - 4,
        64 << 20,
        (128 << 20) + 8,
        size as u64 - 4,
    ];
    for (k, &o) in want.iter().enumerate() {
        // mrs x(k), TPIDRRO_EL0 and mrs x(k), TPIDR_EL0 alternately
        let w: u32 = if k % 2 == 0 { 0xD53B_D060 } else { 0xD53B_D040 } | k as u32;
        data[o as usize..o as usize + 4].copy_from_slice(&w.to_le_bytes());
    }
    // near misses: another system register, and a match at an unaligned offset
    data[0x2000..0x2004].copy_from_slice(&0xD53B_D080u32.to_le_bytes());
    data[0x3002..0x3006].copy_from_slice(&0xD53B_D060u32.to_le_bytes());
    let file = dir.join("dyld_sim_shared_cache_arm64");
    std::fs::write(&file, &data).unwrap();
    let cache = dir.join("cache");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_sable"))
            .args(["sim", "--index-patches"])
            .arg(&cache)
            .arg(&file)
            .output()
            .unwrap()
    };
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let idx: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "idx"))
        .collect();
    assert_eq!(idx.len(), 1, "{idx:?}");
    let got: Vec<u64> = std::fs::read(&idx[0])
        .unwrap()
        .chunks(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    assert_eq!(got, want);
    // a second run keeps the index
    let again = run();
    assert!(again.status.success());
    assert!(String::from_utf8_lossy(&again.stdout).contains("already indexed"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dyld_cache_is_indexed_in_its_executable_mappings_only() {
    let dir = std::env::temp_dir().join(format!("sable-patch-index-dyld-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut data = vec![0u8; 0x30000];
    data[..15].copy_from_slice(b"dyld_v1   arm64");
    data[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes()); // mappingOffset
    data[0x14..0x18].copy_from_slice(&2u32.to_le_bytes()); // mappingCount
    // {address, size, fileOffset, maxProt, initProt}: text r-x, data rw-
    let mapping = |at: usize, data: &mut [u8], off: u64, size: u64, prot: u32| {
        data[at..at + 8].copy_from_slice(&(0x1_8000_0000 + off).to_le_bytes());
        data[at + 8..at + 16].copy_from_slice(&size.to_le_bytes());
        data[at + 16..at + 24].copy_from_slice(&off.to_le_bytes());
        data[at + 24..at + 28].copy_from_slice(&prot.to_le_bytes());
        data[at + 28..at + 32].copy_from_slice(&prot.to_le_bytes());
    };
    mapping(0x100, &mut data, 0x10000, 0x10000, 5);
    mapping(0x120, &mut data, 0x20000, 0x10000, 3);
    let mrs = 0xD53B_D060u32.to_le_bytes();
    data[0x10010..0x10014].copy_from_slice(&mrs); // in text: indexed
    data[0x20010..0x20014].copy_from_slice(&mrs); // in data: not
    data[0x8000..0x8004].copy_from_slice(&mrs); // in the header area: not
    let file = dir.join("dyld_sim_shared_cache_arm64");
    std::fs::write(&file, &data).unwrap();
    let cache = dir.join("cache");
    let out = Command::new(env!("CARGO_BIN_EXE_sable"))
        .args(["sim", "--index-patches"])
        .arg(&cache)
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let idx = std::fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    assert_eq!(std::fs::read(idx).unwrap(), 0x10010u64.to_le_bytes());
    let _ = std::fs::remove_dir_all(&dir);
}
