//! `SABLE_KSTATS=SECS`: every SECS seconds, log what the Darwin personality
//! holds: guest memory by VM tag (mapped and resident), Mach ports by kind
//! with their queued messages, and kqueues. For finding leaks in a soak
//! (docs/real-runtime.md); off by default, and it only reads.

use super::{kq, mach, mem};
use std::collections::BTreeMap;

/// Internal tags for memory Sable maps for the guest on its own behalf
/// (Darwin's VM tags stop at 255; 240-255 are for applications, unused by
/// the system libraries).
pub const TAG_OOL: u32 = 241;
pub const TAG_REPLY: u32 = 242;
pub const TAG_REMAP: u32 = 243;

/// Darwin's VM tags (osfmk/mach/vm_statistics.h) for the ones that matter here.
fn tag_name(t: u32) -> String {
    match t {
        0 => "untagged".into(),
        1 => "malloc".into(),
        2 => "malloc_small".into(),
        3 => "malloc_large".into(),
        4 => "malloc_huge".into(),
        6 => "realloc".into(),
        7 => "malloc_tiny".into(),
        8 => "malloc_large_reusable".into(),
        9 => "malloc_large_reused".into(),
        11 => "malloc_nano".into(),
        12 => "malloc_medium".into(),
        20 => "mach_msg".into(),
        21 => "iokit".into(),
        30 => "stack".into(),
        31 => "guard".into(),
        33 => "dylib".into(),
        53 => "corefoundation".into(),
        60 => "dyld".into(),
        73 => "os_alloc_once".into(),
        74 => "libdispatch".into(),
        TAG_OOL => "sable:ool_copy".into(),
        TAG_REPLY => "sable:reply_ool".into(),
        TAG_REMAP => "sable:vm_remap".into(),
        t => format!("tag{t}"),
    }
}

unsafe extern "C" {
    fn mincore(addr: *mut std::ffi::c_void, len: usize, vec: *mut u8) -> i32;
}

/// Resident bytes of [addr, addr+len) (anonymous: only this process's pages).
fn resident(addr: u64, len: u64) -> u64 {
    let pages = len.div_ceil(4096) as usize;
    let mut v = vec![0u8; pages];
    let r = unsafe { mincore(addr as *mut _, len as usize, v.as_mut_ptr()) };
    if r != 0 {
        return 0;
    }
    v.iter().filter(|b| **b & 1 != 0).count() as u64 * 4096
}

/// One report line.
pub fn report() -> String {
    // guest memory: anonymous regions by tag
    let regions: Vec<(u64, mem::Region)> = {
        let s = mem::SPACE.lock().unwrap();
        s.regions
            .iter()
            .filter(|(_, r)| r.path.is_none())
            .map(|(a, r)| (*a, r.clone()))
            .collect()
    };
    let mut by_tag: BTreeMap<u32, (u64, u64, u64)> = BTreeMap::new();
    for (a, r) in &regions {
        let e = by_tag.entry(r.tag).or_default();
        e.0 += 1;
        e.1 += r.len;
        if r.prot != 0 {
            e.2 += resident(*a, r.len);
        }
    }
    let mut out = String::from("kstats: mem");
    let mut tags: Vec<_> = by_tag.into_iter().collect();
    tags.sort_by_key(|(_, (_, _, res))| std::cmp::Reverse(*res));
    for (t, (n, len, res)) in tags.iter().take(10) {
        out += &format!(" {}={}x/{}M/{}M", tag_name(*t), n, len >> 20, res >> 20);
    }
    out += &format!(" | {}", mach::port_kinds());
    out += &format!(" | {}", kq::stats());
    out += &format!(" | {}", super::thread::wq_stats());
    out
}

/// SABLE_KSTATS_DISPATCH=1: what the libdispatch continuation heap holds,
/// as the most common `dc_func` values (offset 32 of each 64-byte slot)
/// that point into the dyld shared cache, with their counts.
fn dispatch_funcs(regions: &[(u64, mem::Region)]) -> String {
    let mut hist: std::collections::HashMap<u64, u64> = Default::default();
    for (a, r) in regions {
        if r.tag != 74 || r.prot & 1 == 0 {
            continue;
        }
        let mut page = *a;
        while page < a + r.len {
            if resident(page, 4096) != 0 {
                for slot in (0..4096u64).step_by(64) {
                    let f = unsafe { std::ptr::read_volatile((page + slot + 32) as *const u64) };
                    if (0x1_8000_0000..0x3_0000_0000).contains(&f) {
                        *hist.entry(f).or_default() += 1;
                    }
                }
            }
            page += 4096;
        }
    }
    let mut v: Vec<_> = hist.into_iter().collect();
    v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let mut out = String::from("kstats: dispatch heap dc_func");
    for (f, n) in v.iter().take(8) {
        out += &format!(" {f:#x}x{n}");
    }
    out
}

pub fn start(secs: u64) {
    super::thread::spawn_host("kstats", move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            super::log(&report());
            if std::env::var("SABLE_KSTATS_DISPATCH").as_deref() == Ok("1") {
                let regions: Vec<(u64, mem::Region)> = {
                    let s = mem::SPACE.lock().unwrap();
                    s.regions.iter().map(|(a, r)| (*a, r.clone())).collect()
                };
                super::log(&dispatch_funcs(&regions));
            }
        }
    });
}
