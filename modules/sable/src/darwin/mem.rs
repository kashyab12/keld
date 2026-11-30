//! Guest address space: a bump arena below 2^47 for "anywhere" allocations, a
//! record of every guest mapping (for vm_region and F_GETPATH style queries),
//! and the load-time rewrite of Darwin-only system register reads in every
//! mapping that becomes executable.

use super::sys;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;

pub const PAGE: u64 = 0x4000; // Darwin arm64 page size
pub const ARENA_START: u64 = 0x10_0000_0000; // above the shared region (0x1_8000_0000..0x2_8000_0000) and the commpage
pub const ARENA_END: u64 = 0x7f00_0000_0000;

#[derive(Clone, Debug)]
pub struct Region {
    pub len: u64,
    pub prot: i32,
    pub path: Option<String>,
    pub file_off: u64,
    pub tag: u32,
}

pub struct Space {
    next: u64,
    pub regions: BTreeMap<u64, Region>,
}

pub static SPACE: Mutex<Space> = Mutex::new(Space {
    next: ARENA_START,
    regions: BTreeMap::new(),
});

pub fn round_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

/// Darwin protection bits are the same as Linux's (R=1, W=2, X=4).
pub fn host_prot(p: i32) -> i32 {
    p & 7
}

impl Space {
    /// Start addresses of the regions that overlap [addr, end): the one that
    /// contains `addr` (if any) and those starting before `end`. Not every
    /// region below `end`: dyld changes protections thousands of times per
    /// launch over a map of thousands of regions.
    fn overlapping(&self, addr: u64, end: u64) -> Vec<u64> {
        let from = self
            .regions
            .range(..=addr)
            .next_back()
            .map_or(addr, |(k, _)| *k);
        self.regions.range(from..end).map(|(k, _)| *k).collect()
    }

    /// Remove [addr, addr+len) from the records (splitting regions).
    pub fn forget(&mut self, addr: u64, len: u64) {
        let end = addr + len;
        let keys = self.overlapping(addr, end);
        for k in keys {
            let r = self.regions[&k].clone();
            let rend = k + r.len;
            if rend <= addr {
                continue;
            }
            self.regions.remove(&k);
            if k < addr {
                self.regions.insert(
                    k,
                    Region {
                        len: addr - k,
                        ..r.clone()
                    },
                );
            }
            if rend > end {
                let delta = end - k;
                self.regions.insert(
                    end,
                    Region {
                        len: rend - end,
                        file_off: r.file_off + delta,
                        ..r
                    },
                );
            }
        }
    }

    pub fn record(&mut self, addr: u64, len: u64, region: Region) {
        self.forget(addr, len);
        self.regions.insert(addr, Region { len, ..region });
    }

    pub fn set_prot(&mut self, addr: u64, len: u64, prot: i32) {
        let end = addr + len;
        let keys = self.overlapping(addr, end);
        for k in keys {
            let r = self.regions[&k].clone();
            let rend = k + r.len;
            if rend <= addr {
                continue;
            }
            let s = k.max(addr);
            let e = rend.min(end);
            let off = r.file_off + (s - k);
            self.record(
                s,
                e - s,
                Region {
                    prot,
                    file_off: off,
                    ..r
                },
            );
        }
    }

    pub fn find(&self, addr: u64) -> Option<(u64, Region)> {
        let (k, r) = self.regions.range(..=addr).next_back()?;
        (addr < k + r.len).then(|| (*k, r.clone()))
    }

    /// First region at or above `addr`.
    pub fn next_from(&self, addr: u64) -> Option<(u64, Region)> {
        if let Some(hit) = self.find(addr) {
            return Some(hit);
        }
        self.regions
            .range(addr..)
            .next()
            .map(|(k, r)| (*k, r.clone()))
    }

    /// Reserve address space anywhere in the arena (no mapping yet beyond PROT_NONE).
    pub fn reserve(&mut self, len: u64, align: u64) -> Option<u64> {
        let align = align.max(PAGE);
        let len = round_up(len, PAGE);
        for _ in 0..4096 {
            let addr = round_up(self.next, align);
            if addr + len > ARENA_END {
                return None;
            }
            let p = unsafe {
                sys::mmap(
                    addr as *mut c_void,
                    len as usize,
                    0,
                    sys::MAP_PRIVATE
                        | sys::MAP_ANON
                        | sys::MAP_NORESERVE
                        | sys::MAP_FIXED_NOREPLACE,
                    -1,
                    0,
                )
            };
            if p != sys::MAP_FAILED && p as u64 == addr {
                self.next = addr + len;
                return Some(addr);
            }
            if p != sys::MAP_FAILED {
                unsafe { sys::munmap(p, len as usize) };
            }
            self.next = addr + len.max(1 << 24);
        }
        None
    }
}

/// Purgeable memory (allocated with VM_FLAGS_PURGABLE): start -> (len,
/// state). Sable never purges, so a volatile range keeps its contents and
/// is never reported VM_PURGABLE_EMPTY.
static PURGABLE: Mutex<BTreeMap<u64, (u64, i32)>> = Mutex::new(BTreeMap::new());

pub fn mark_purgable(addr: u64, len: u64) {
    PURGABLE.lock().unwrap().insert(addr, (len, 0)); // VM_PURGABLE_NONVOLATILE
}

fn forget_purgable(addr: u64, len: u64) {
    let mut p = PURGABLE.lock().unwrap();
    let gone: Vec<u64> = p
        .range(..addr + len)
        .filter(|(a, (l, _))| **a + *l > addr)
        .map(|(a, _)| *a)
        .collect();
    for a in gone {
        p.remove(&a);
    }
}

pub const VM_PURGABLE_SET_STATE: i32 = 0;
pub const VM_PURGABLE_GET_STATE: i32 = 1;
pub const VM_PURGABLE_PURGE_ALL: i32 = 2;
pub const VM_PURGABLE_SET_STATE_FROM_KERNEL: i32 = 3;

/// vm_purgable_control(address, control, state) as XNU's
/// vm_map_purgable_control: the old state for SET_STATE, the state for
/// GET_STATE. Errors are kern_return_t values.
pub fn purgable_control(addr: u64, control: i32, state: i32) -> Result<i32, u32> {
    const KERN_INVALID_ADDRESS: u32 = 1;
    const KERN_PROTECTION_FAILURE: u32 = 2;
    const KERN_INVALID_ARGUMENT: u32 = 4;
    match control {
        VM_PURGABLE_PURGE_ALL => return Ok(state),
        VM_PURGABLE_SET_STATE | VM_PURGABLE_GET_STATE | VM_PURGABLE_SET_STATE_FROM_KERNEL => {}
        _ => return Err(KERN_INVALID_ARGUMENT),
    }
    let set = control != VM_PURGABLE_GET_STATE;
    // the state's low two bits; the rest are volatile-group and behaviour flags
    if set && state & 3 == 3 {
        return Err(KERN_INVALID_ARGUMENT); // VM_PURGABLE_DENY cannot be set
    }
    let prot = match SPACE.lock().unwrap().find(addr) {
        Some((_, r)) => r.prot,
        None => return Err(KERN_INVALID_ADDRESS),
    };
    if set && prot & 2 == 0 {
        return Err(KERN_PROTECTION_FAILURE);
    }
    let mut p = PURGABLE.lock().unwrap();
    let Some((_, (_, cur))) = p
        .range_mut(..=addr)
        .next_back()
        .filter(|(a, (l, _))| addr < **a + *l)
    else {
        return Err(KERN_INVALID_ARGUMENT); // not purgeable memory
    };
    let old = *cur;
    if set {
        *cur = state & 3;
    }
    Ok(old)
}

/// Map anonymous zeroed memory. `fixed` replaces whatever is there.
pub fn map_anon(addr: Option<u64>, len: u64, prot: i32, align: u64, tag: u32) -> Result<u64, i32> {
    let len = round_up(len, PAGE);
    let mut space = SPACE.lock().unwrap();
    let addr = match addr {
        Some(a) => {
            forget_purgable(a, len);
            a
        }
        None => space.reserve(len, align).ok_or(12)?,
    };
    let p = unsafe {
        sys::mmap(
            addr as *mut c_void,
            len as usize,
            host_prot(prot),
            sys::MAP_PRIVATE | sys::MAP_ANON | sys::MAP_FIXED | sys::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if p == sys::MAP_FAILED {
        return Err(sys::errno());
    }
    space.record(
        addr,
        len,
        Region {
            len,
            prot,
            path: None,
            file_off: 0,
            tag,
        },
    );
    Ok(addr)
}

pub fn fd_path(fd: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// Map a file range. Executable mappings are mapped writable first, patched,
/// then given their final protection.
pub fn map_file(
    addr: Option<u64>,
    len: u64,
    prot: i32,
    shared: bool,
    fd: i32,
    off: u64,
) -> Result<u64, i32> {
    let maplen = round_up(len, 0x1000);
    let mut space = SPACE.lock().unwrap();
    let addr = match addr {
        Some(a) => a,
        None => space.reserve(round_up(len, PAGE), PAGE).ok_or(12)?,
    };
    let exec = prot & sys::PROT_EXEC != 0;
    let first = if exec {
        sys::PROT_READ | sys::PROT_WRITE
    } else {
        host_prot(prot)
    };
    let flags = if shared && !exec {
        sys::MAP_SHARED
    } else {
        sys::MAP_PRIVATE
    } | sys::MAP_FIXED;
    let p = unsafe {
        sys::mmap(
            addr as *mut c_void,
            maplen as usize,
            first,
            flags,
            fd,
            off as i64,
        )
    };
    if p == sys::MAP_FAILED {
        return Err(sys::errno());
    }
    let path = fd_path(fd);
    if exec {
        patch_exec(addr, len, path.as_deref(), off);
        unsafe { sys::mprotect(addr as *mut c_void, maplen as usize, host_prot(prot)) };
    }
    space.record(
        addr,
        round_up(len, PAGE),
        Region {
            len,
            prot,
            path,
            file_off: off,
            tag: 0,
        },
    );
    Ok(addr)
}

pub fn protect(addr: u64, len: u64, prot: i32) -> Result<(), i32> {
    let len = round_up(len, 0x1000);
    let mut space = SPACE.lock().unwrap();
    if prot & sys::PROT_EXEC != 0 {
        // Becoming executable: patch whatever was not executable before.
        let mut need = false;
        let mut a = addr;
        while a < addr + len {
            match space.find(a) {
                Some((k, r)) => {
                    if r.prot & sys::PROT_EXEC == 0 {
                        need = true;
                    }
                    a = k + r.len.max(1);
                }
                None => {
                    need = true;
                    break;
                }
            }
        }
        if need {
            let r = unsafe {
                sys::mprotect(
                    addr as *mut c_void,
                    len as usize,
                    sys::PROT_READ | sys::PROT_WRITE,
                )
            };
            if r != 0 {
                return Err(sys::errno());
            }
            patch_exec(addr, len, None, 0);
        }
    }
    let r = unsafe { sys::mprotect(addr as *mut c_void, len as usize, host_prot(prot)) };
    if r != 0 {
        return Err(sys::errno());
    }
    space.set_prot(addr, len, prot);
    Ok(())
}

pub fn unmap(addr: u64, len: u64) -> Result<(), i32> {
    let len = round_up(len, 0x1000);
    let mut space = SPACE.lock().unwrap();
    // Keep the range reserved so the arena never hands it to the host.
    let p = unsafe {
        sys::mmap(
            addr as *mut c_void,
            len as usize,
            0,
            sys::MAP_PRIVATE | sys::MAP_ANON | sys::MAP_FIXED | sys::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if p == sys::MAP_FAILED {
        return Err(sys::errno());
    }
    space.forget(addr, len);
    drop(space);
    forget_purgable(addr, len);
    super::trap::code_changed(addr, len);
    Ok(())
}

pub static PATCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Rewrite Darwin EL0 system register reads that mean something else on Linux:
/// - `mrs Xt, TPIDRRO_EL0` (Darwin TSD base) -> `mrs Xt, TPIDR_EL0`
/// - `mrs Xt, TPIDR_EL0` (Darwin CPU number/cluster) -> `movz Xt, #0`
///
/// The range must be writable. Results for file mappings are cached on disk
/// (keyed by path, size, mtime and range) so the 2 GB simulator cache text is
/// scanned once, not on every launch.
/// Under xjit nothing is rewritten (the translator reads TPIDRRO_EL0 from its
/// state); new code at this range only drops stale translations.
#[cfg(target_arch = "x86_64")]
pub fn patch_exec(addr: u64, len: u64, _path: Option<&str>, _off: u64) {
    super::trap::code_changed(addr, len);
}

#[cfg(target_arch = "aarch64")]
pub fn patch_exec(addr: u64, len: u64, path: Option<&str>, off: u64) {
    let key = path.and_then(|p| {
        let md = std::fs::metadata(p).ok()?;
        use std::os::unix::fs::MetadataExt;
        let mut h: u64 = 0xcbf29ce484222325;
        for b in p.bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        Some(format!(
            "{h:016x}-{}-{}-{off:x}-{len:x}",
            md.size(),
            md.mtime()
        ))
    });
    let cache_dir = std::env::var("SABLE_SIM_CACHE").ok();
    let cache_file = match (&key, &cache_dir) {
        (Some(k), Some(d)) => Some(format!("{d}/patch-{k}.bin")),
        _ => None,
    };
    let words = len / 4;
    let base = addr as *mut u32;
    let mut hits: Vec<u32> = Vec::new();
    if let Some(cf) = cache_file.as_ref().and_then(|f| std::fs::read(f).ok()) {
        hits = cf
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
    } else {
        for i in 0..words {
            let w = unsafe { *base.add(i as usize) };
            if (w & 0xFFFF_FFC0) == 0xD53B_D040 {
                hits.push(i as u32);
            }
        }
        if let Some(cf) = &cache_file {
            let bytes: Vec<u8> = hits.iter().flat_map(|h| h.to_le_bytes()).collect();
            let tmp = format!("{cf}.{}", std::process::id());
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, cf);
            }
        }
    }
    let mut n = 0;
    for &i in &hits {
        if u64::from(i) >= words {
            continue;
        }
        let p = unsafe { base.add(i as usize) };
        let w = unsafe { *p };
        let rt = w & 0x1f;
        let new = match w & 0xFFFF_FFE0 {
            0xD53B_D060 => 0xD53B_D040 | rt,
            0xD53B_D040 => 0xD280_0000 | rt,
            _ => continue,
        };
        unsafe { *p = new };
        // only the rewritten word: cache maintenance over the whole range
        // would fault in every page of a 2 GB cache on every launch
        sys::flush_icache(p as u64, 4);
        n += 1;
    }
    PATCHED.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purgable_control_follows_xnu() {
        let a = map_anon(None, 4 * PAGE, 3, PAGE, 0).unwrap();
        // not allocated purgeable
        assert_eq!(purgable_control(a, VM_PURGABLE_GET_STATE, 0), Err(4));
        mark_purgable(a, 4 * PAGE);
        assert_eq!(purgable_control(a + PAGE, VM_PURGABLE_GET_STATE, 0), Ok(0));
        // volatile, with a volatile-group flag: the old state comes back
        assert_eq!(purgable_control(a, VM_PURGABLE_SET_STATE, 1 | 0x100), Ok(0));
        assert_eq!(purgable_control(a, VM_PURGABLE_GET_STATE, 0), Ok(1));
        // never purged: back to nonvolatile reports volatile, not empty
        assert_eq!(purgable_control(a, VM_PURGABLE_SET_STATE, 0), Ok(1));
        assert_eq!(purgable_control(a, VM_PURGABLE_SET_STATE, 3), Err(4));
        assert_eq!(purgable_control(a, 9, 0), Err(4));
        assert_eq!(purgable_control(a, VM_PURGABLE_PURGE_ALL, 0), Ok(0));
        protect(a, 4 * PAGE, 1).unwrap();
        assert_eq!(purgable_control(a, VM_PURGABLE_SET_STATE, 1), Err(2));
        unmap(a, 4 * PAGE).unwrap();
        assert_eq!(purgable_control(a, VM_PURGABLE_GET_STATE, 0), Err(1));
    }
}
