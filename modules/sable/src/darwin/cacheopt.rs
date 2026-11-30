//! Let the Swift and ObjC runtimes use the shared cache's precomputed tables.
//!
//! Sable loads its own `libsystem_kernel`, `libsystem_platform` and
//! `libsystem_pthread` (hostlibs.rs). The iOS 27 simulator cache lists those
//! paths too, so dyld_sim reports them as `dylib-from-disk-to-override-cache`
//! and `dyld_shared_cache_some_image_overridden()` answers 1. libswiftCore
//! then distrusts the cache: it registers every image's conformance section
//! (178 sections, 118,699 records for a SwiftUI app) and scans all of them
//! linearly on each conformance-cache miss. That was 20% of a warm
//! SwiftUI launch's CPU. libobjc reads the same answer for its own
//! preoptimisation.
//!
//! The tables are still right: the three replacement images define no Swift
//! conformances and no ObjC classes, categories or protocols, so nothing in
//! the cache's tables refers to what they replace. Before the initializers
//! (so before libswiftCore or libobjc ask, and before a zygote template
//! forks) Sable makes libdyld's `dyld_shared_cache_some_image_overridden`
//! return 0. `SABLE_SIM_CACHE_OVERRIDDEN=1` keeps dyld's own answer.

use super::{log, rd32, rd64, read_cstr};

/// The mapped base of the main shared cache file, if it is mapped.
fn cache_base() -> Option<u64> {
    let space = super::mem::SPACE.lock().unwrap();
    space
        .regions
        .iter()
        .filter(|(_, r)| {
            r.file_off == 0
                && r.path
                    .as_deref()
                    .is_some_and(|p| p.ends_with("/dyld_sim_shared_cache_arm64"))
        })
        .map(|(a, _)| *a)
        .find(|&a| {
            super::zygote::safe_read32(a) == Some(u32::from_le_bytes(*b"dyld"))
                && rd32(a + 4) == u32::from_le_bytes(*b"_v1 ")
        })
}

/// The mapped header of the cache image installed at `install_name`.
fn image_header(base: u64, install_name: &str) -> Option<u64> {
    let mapping_offset = rd32(base + 0x10) as u64;
    let (off, count) = if mapping_offset >= 0x1c8 {
        (rd32(base + 0x1c0) as u64, rd32(base + 0x1c4) as u64)
    } else {
        (rd32(base + 0x18) as u64, rd32(base + 0x1c) as u64)
    };
    if count == 0 || count > 100_000 {
        return None;
    }
    // dyld_cache_mapping_info[0].address: where the cache meant its start to be
    let slide = base.wrapping_sub(rd64(base + mapping_offset));
    (0..count)
        .map(|i| base + off + i * 32) // dyld_cache_image_info
        .find(|&r| read_cstr(base + rd32(r + 24) as u64) == install_name)
        .map(|r| rd64(r).wrapping_add(slide))
}

/// Before the initializers: make `dyld_shared_cache_some_image_overridden`
/// answer 0 (see the module comment). Returns whether it did.
pub fn trust_cache_tables() -> bool {
    if std::env::var("SABLE_SIM_CACHE_OVERRIDDEN").is_ok_and(|v| v == "1") {
        return false;
    }
    let Some(base) = cache_base() else {
        return false;
    };
    let Some(f) = image_header(base, "/usr/lib/system/libdyld.dylib").and_then(|h| {
        super::zygote::symbol_in_image(h, "_dyld_shared_cache_some_image_overridden")
    }) else {
        log(
            "cacheopt: libdyld's dyld_shared_cache_some_image_overridden not found; Swift scans every conformance record",
        );
        return false;
    };
    // mov w0, #0; ret
    super::mem::rewrite_code(f, &[0x5280_0000, 0xD65F_03C0])
}
