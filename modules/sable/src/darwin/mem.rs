//! Guest address space: a bump arena below 2^47 for "anywhere" allocations, a
//! record of every guest mapping (for vm_region and F_GETPATH style queries),
//! and the load-time rewrite of Darwin-only system register reads in every
//! mapping that becomes executable.

use super::sys;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

pub const PAGE: u64 = 0x4000; // Darwin arm64 page size
pub const ARENA_START: u64 = 0x10_0000_0000; // above the shared region (0x1_8000_0000..0x2_8000_0000) and the commpage
pub const ARENA_END: u64 = 0x7f00_0000_0000;

#[derive(Clone, Copy, Debug)]
pub enum PageBacking {
    Other,
    PrivateFile,
    Shared,
}

#[derive(Clone, Debug)]
pub struct Region {
    pub len: u64,
    pub prot: i32,
    pub max_prot: i32,
    pub path: Option<String>,
    pub file_off: u64,
    pub backing: PageBacking,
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

/// Read a guest buffer that may be unmapped: `write` from it into a pipe fails with
/// EFAULT instead of faulting. (Not process_vm_readv: the sandbox's seccomp
/// filter refuses it, since it could name another process.)
pub fn safe_read(addr: u64, buf: &mut [u8]) -> bool {
    read_prefix(addr, buf) == Ok(buf.len())
}

/// Read up to the first inaccessible host page. A regular file mapping can
/// end in a partial Darwin page, with fewer file-backed pages on Linux.
fn read_prefix(addr: u64, buf: &mut [u8]) -> Result<usize, i32> {
    let mut pipe = [0i32; 2];
    sys::call(
        sys::nr::PIPE2,
        [pipe.as_mut_ptr() as u64, 0o2000000, 0, 0, 0, 0],
    )?;
    let result = (|| {
        let mut copied = 0;
        for chunk in buf.chunks_mut(4096) {
            let len = chunk.len() as u64;
            match sys::call(
                sys::nr::WRITE,
                [
                    pipe[1] as u64,
                    addr.wrapping_add(copied as u64),
                    len,
                    0,
                    0,
                    0,
                ],
            ) {
                Err(14) => break, // EFAULT
                Ok(n) if n == len => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(5), // short atomic pipe write
            }
            let n = sys::call(
                sys::nr::READ,
                [pipe[0] as u64, chunk.as_mut_ptr() as u64, len, 0, 0, 0],
            )?;
            if n != len {
                return Err(5);
            }
            copied += chunk.len();
        }
        Ok(copied)
    })();
    for fd in pipe {
        let _ = sys::call(sys::nr::CLOSE, [fd as u64, 0, 0, 0, 0, 0]);
    }
    result
}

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

/// Map anonymous zeroed memory. `fixed` replaces whatever is there.
pub fn map_anon(addr: Option<u64>, len: u64, prot: i32, align: u64, tag: u32) -> Result<u64, i32> {
    map_anon_with_backing(addr, len, prot, align, tag, false)
}

pub fn map_anon_with_backing(
    addr: Option<u64>,
    len: u64,
    prot: i32,
    align: u64,
    tag: u32,
    shared: bool,
) -> Result<u64, i32> {
    let mode = if shared {
        sys::MAP_SHARED
    } else {
        sys::MAP_PRIVATE
    };
    let len = round_up(len, PAGE);
    let mut space = SPACE.lock().unwrap();
    let addr = match addr {
        Some(a) => a,
        None => space.reserve(len, align).ok_or(12)?,
    };
    SHARED
        .lock()
        .unwrap()
        .retain(|&(a, l)| a + l <= addr || a >= addr + len);
    let p = unsafe {
        sys::mmap(
            addr as *mut c_void,
            len as usize,
            host_prot(prot),
            mode | sys::MAP_ANON | sys::MAP_FIXED | sys::MAP_NORESERVE,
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
            max_prot: 7,
            path: None,
            file_off: 0,
            backing: if shared {
                PageBacking::Shared
            } else {
                PageBacking::Other
            },
            tag,
        },
    );
    Ok(addr)
}

/// Ranges whose pages are shared anonymous memory (aliased by a
/// `mach_vm_remap` that did not copy): remapping them again only adds an
/// alias.
static SHARED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// Map `len` bytes at `dst` (or anywhere) that alias the pages at `src`, as
/// XNU's vm_remap with copy FALSE does: both addresses then see each
/// other's writes. Private anonymous pages cannot be aliased on Linux, so
/// the source range first moves onto shared anonymous pages holding the
/// same bytes; then `mremap` with an old size of 0 duplicates that mapping.
pub fn alias(src: u64, dst: Option<u64>, len: u64, align: u64, prot: i32) -> Result<u64, i32> {
    let len = round_up(len, PAGE);
    let end = src.checked_add(len).ok_or(22)?;
    let (max_prot, backing) = {
        let space = SPACE.lock().unwrap();
        let regions = space.overlapping(src, end);
        let source = space.find(src).filter(|(k, r)| end <= k + r.len);
        let mut ceiling = 7;
        for k in regions {
            let r = &space.regions[&k];
            if k + r.len > src {
                ceiling &= r.max_prot;
                // Moving multiple objects onto new pages would break existing aliases.
                if source.is_none() && !matches!(r.backing, PageBacking::Other) {
                    return Err(22);
                }
            }
        }
        let pages = source.map_or(PageBacking::Other, |(_, r)| r.backing);
        (ceiling, pages)
    };
    if prot & !max_prot != 0 {
        return Err(13);
    }
    let already = match backing {
        PageBacking::Shared => true,
        PageBacking::PrivateFile if prot == sys::PROT_READ => {
            // Use the same promotion as a named entry, including the final
            // partial file page. The source keeps the object after this call.
            MemoryEntry::share_readonly(src, len, false).map_err(|_| 12)?;
            true
        }
        PageBacking::PrivateFile => false,
        PageBacking::Other => SHARED
            .lock()
            .unwrap()
            .iter()
            .any(|&(a, l)| src >= a && end <= a + l),
    };
    if !already {
        let tmp = unsafe {
            sys::mmap(
                std::ptr::null_mut(),
                len as usize,
                libc_rw(),
                sys::MAP_SHARED | sys::MAP_ANON,
                -1,
                0,
            )
        };
        if tmp == sys::MAP_FAILED {
            return Err(sys::errno());
        }
        unsafe { std::ptr::copy_nonoverlapping(src as *const u8, tmp as *mut u8, len as usize) };
        // MREMAP_MAYMOVE | MREMAP_FIXED: the shared pages replace the private ones
        sys::call(sys::nr::MREMAP, [tmp as u64, len, len, 3, src, 0])?;
        let _ = protect(src, len, prot);
        SHARED.lock().unwrap().push((src, len));
    }
    let dest_pages = if matches!(backing, PageBacking::Other) {
        PageBacking::Other
    } else {
        if !already {
            let mut space = SPACE.lock().unwrap();
            if let Some((k, r)) = space.find(src) {
                space.record(
                    src,
                    len,
                    Region {
                        backing: PageBacking::Shared,
                        file_off: r.file_off + (src - k),
                        ..r
                    },
                );
            }
        }
        PageBacking::Shared
    };
    let dst = match dst {
        Some(d) => d,
        None => SPACE.lock().unwrap().reserve(len, align).ok_or(12)?,
    };
    sys::call(sys::nr::MREMAP, [src, 0, len, 3, dst, 0])?;
    let _ = protect(dst, len, prot);
    SHARED.lock().unwrap().push((dst, len));
    SPACE.lock().unwrap().record(
        dst,
        len,
        Region {
            len,
            prot,
            max_prot,
            path: None,
            file_off: 0,
            backing: dest_pages,
            tag: super::kstats::TAG_REMAP,
        },
    );
    Ok(dst)
}

fn libc_rw() -> i32 {
    host_prot(3)
}

pub fn fd_path(fd: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// View services Sable runs inside the app (agent: service hosts): their
/// executables load into the app as bundles. dyld refuses to dlopen a main
/// executable, so the Mach-O header's filetype reads MH_BUNDLE in memory
/// (header reads and mappings of offset 0); the file is not changed.
const COLOR_PICKER: &str = "Applications/ColorPickerUIService.app/ColorPickerUIService";

pub fn is_in_process_service(path: &str) -> bool {
    if !path.ends_with(COLOR_PICKER) {
        return false;
    }
    static SERVICE_PATH: std::sync::OnceLock<Option<std::path::PathBuf>> =
        std::sync::OnceLock::new();
    SERVICE_PATH
        .get_or_init(|| {
            let root = &super::CONFIG.get()?.root;
            std::fs::canonicalize(std::path::Path::new(root).join(COLOR_PICKER)).ok()
        })
        .as_deref()
        == Some(std::path::Path::new(path))
}

/// dyld reads the file type with pread and maps the header privately.
pub fn bundle_header(buf: u64, off: u64, len: u64) {
    const FILETYPE: u64 = 12;
    if off > FILETYPE || len < FILETYPE + 4 - off {
        return;
    }
    unsafe {
        if off == 0 && std::ptr::read_unaligned(buf as *const u32) != 0xfeed_facf {
            return;
        }
        let p = (buf + (FILETYPE - off)) as *mut u32;
        if std::ptr::read_unaligned(p) == 2 {
            std::ptr::write_unaligned(p, 8);
        }
    }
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
    let mut stat = [0; 128];
    let private_file = addr.is_none()
        && !shared
        && prot == sys::PROT_READ
        && sys::stat_generic(sys::nr::FSTAT, [fd as u64, 0, 0, 0, 0, 0], &mut stat).is_ok()
        && u32::from_ne_bytes(stat[16..20].try_into().unwrap()) & 0o170000 == 0o100000;
    // A share of the last guest page must include any file data past len.
    let maplen = round_up(len, if private_file { PAGE } else { 0x1000 });
    let mut space = SPACE.lock().unwrap();
    let addr = match addr {
        Some(a) => a,
        None => space.reserve(round_up(len, PAGE), PAGE).ok_or(12)?,
    };
    let exec = prot & sys::PROT_EXEC != 0;
    let path = fd_path(fd);
    let header = off == 0 && len >= 16 && path.as_deref().is_some_and(is_in_process_service);
    let first = if exec || header {
        sys::PROT_READ | sys::PROT_WRITE
    } else {
        host_prot(prot)
    };
    let flags = if shared && !exec && !header {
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
    if header {
        bundle_header(addr, 0, len);
    }
    if exec {
        patch_exec(addr, len, path.as_deref(), off);
    }
    if (exec || header)
        && unsafe { sys::mprotect(addr as *mut c_void, maplen as usize, host_prot(prot)) } != 0
    {
        let error = sys::errno();
        unsafe { sys::munmap(addr as *mut c_void, maplen as usize) };
        return Err(error);
    }
    space.record(
        addr,
        round_up(len, PAGE),
        Region {
            len,
            prot,
            max_prot: 7,
            path,
            file_off: off,
            backing: if private_file && !header {
                PageBacking::PrivateFile
            } else {
                PageBacking::Other
            },
            tag: 0,
        },
    );
    Ok(addr)
}

/// Immutable copies can be sent as bytes over the bridge. A live share
/// retains a Linux mapping independently of the source address and the port.
#[derive(Clone)]
pub struct MemoryEntry {
    backing: EntryBacking,
    pub protection: u32,
    data_offset: u64,
}

#[derive(Clone)]
enum EntryBacking {
    Copy(Arc<[u8]>),
    Share(Arc<SharedMapping>),
}

struct SharedMapping {
    addr: u64,
    len: u64,
}

impl Drop for SharedMapping {
    fn drop(&mut self) {
        unsafe { sys::munmap(self.addr as *mut c_void, self.len as usize) };
    }
}

// Leave space for the Mach message in the bridge's 256 MiB frame.
pub const MAX_ENTRY_SIZE: usize = 128 << 20;

impl MemoryEntry {
    pub fn from_copy(bytes: Arc<[u8]>, protection: u32) -> Self {
        Self {
            backing: EntryBacking::Copy(bytes),
            protection,
            data_offset: 0,
        }
    }

    pub fn copy_bytes(&self) -> Option<&Arc<[u8]>> {
        match &self.backing {
            EntryBacking::Copy(bytes) => Some(bytes),
            EntryBacking::Share(_) => None,
        }
    }

    fn page_len(&self) -> u64 {
        match &self.backing {
            EntryBacking::Copy(bytes) => bytes.len() as u64,
            EntryBacking::Share(mapping) => mapping.len,
        }
    }

    pub fn data_offset(&self) -> u64 {
        self.data_offset
    }

    pub fn size(&self) -> u64 {
        self.page_len() - self.data_offset
    }

    pub fn create(addr: u64, size: u64, permission: u32) -> Result<Self, u32> {
        use super::mach::{
            KERN_INVALID_ADDRESS, KERN_INVALID_ARGUMENT, KERN_NOT_SUPPORTED,
            KERN_PROTECTION_FAILURE,
        };
        const VM_COPY: u32 = 0x20_0000;
        const PROT_MASK: u32 = 0x40;
        const VM_SHARE: u32 = 0x40_0000;
        const USE_DATA_ADDR: u32 = 0x10_0000;
        if permission & VM_SHARE != 0 {
            if permission & !(VM_SHARE | USE_DATA_ADDR | PROT_MASK) != 1 {
                return Err(KERN_NOT_SUPPORTED);
            }
            return Self::share_readonly(addr, size, permission & USE_DATA_ADDR != 0);
        }
        if permission & VM_COPY == 0 || permission & !(VM_COPY | PROT_MASK | 3) != 0 {
            return Err(KERN_NOT_SUPPORTED);
        }
        let start = addr & !(PAGE - 1);
        let end = addr
            .checked_add(size)
            .and_then(|n| n.checked_add(PAGE - 1))
            .ok_or(KERN_INVALID_ARGUMENT)?
            & !(PAGE - 1);
        if size == 0 || end - start > MAX_ENTRY_SIZE as u64 {
            return Err(KERN_INVALID_ARGUMENT);
        }
        let space = SPACE.lock().unwrap();
        let mut a = start;
        let mut prot = permission & 3;
        while a < end {
            let (k, r) = space.find(a).ok_or(KERN_INVALID_ADDRESS)?;
            if r.prot & 1 == 0 {
                return Err(KERN_PROTECTION_FAILURE);
            }
            if permission & PROT_MASK != 0 {
                prot &= r.prot as u32;
            } else if prot & !(r.prot as u32) != 0 {
                return Err(KERN_PROTECTION_FAILURE);
            }
            a = k + r.len;
        }
        let mut bytes = vec![0; (end - start) as usize];
        if !safe_read(start, &mut bytes) {
            return Err(KERN_INVALID_ADDRESS);
        }
        Ok(Self::from_copy(bytes.into(), prot))
    }

    /// Retain a shared object independently of its producer. A private file
    /// range can be promoted while its source is read-only. A purgable VM
    /// allocation already has shared pages, including while the source is writable.
    fn share_readonly(addr: u64, size: u64, preserve_offset: bool) -> Result<Self, u32> {
        use super::mach::{
            KERN_INVALID_ADDRESS, KERN_INVALID_ARGUMENT, KERN_NO_SPACE, KERN_NOT_SUPPORTED,
        };
        let start = addr & !(PAGE - 1);
        let offset = addr - start;
        let end = addr
            .checked_add(size)
            .and_then(|v| v.checked_add(PAGE - 1))
            .ok_or(KERN_INVALID_ARGUMENT)?
            & !(PAGE - 1);
        let len = end - start;
        if size == 0 || len > MAX_ENTRY_SIZE as u64 {
            return Err(KERN_INVALID_ARGUMENT);
        }
        let mut space = SPACE.lock().unwrap();
        let (base, region) = space.find(start).ok_or(KERN_INVALID_ADDRESS)?;
        if region.prot & sys::PROT_READ == 0
            || end > base + region.len
            || super::zygote::before_app_fork()
        {
            return Err(KERN_NOT_SUPPORTED);
        }
        let mapping = match region.backing {
            PageBacking::Other => return Err(KERN_NOT_SUPPORTED),
            PageBacking::Shared => {
                let anchor = sys::call(sys::nr::MREMAP, [start, 0, len, 1, 0, 0])
                    .map_err(|_| KERN_NO_SPACE)?;
                let mapping = SharedMapping { addr: anchor, len };
                if unsafe { sys::mprotect(anchor as *mut c_void, len as usize, sys::PROT_READ) }
                    != 0
                {
                    return Err(KERN_NO_SPACE);
                }
                mapping
            }
            PageBacking::PrivateFile => {
                if region.prot != sys::PROT_READ {
                    return Err(KERN_NOT_SUPPORTED);
                }
                let ptr = unsafe {
                    sys::mmap(
                        std::ptr::null_mut(),
                        len as usize,
                        3,
                        sys::MAP_SHARED | sys::MAP_ANON,
                        -1,
                        0,
                    )
                };
                if ptr == sys::MAP_FAILED {
                    return Err(KERN_NO_SPACE);
                }
                let mapping = SharedMapping {
                    addr: ptr as u64,
                    len,
                };
                // The rest of the final guest page is zero-filled.
                let buf = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<u8>(), len as usize) };
                let copied = read_prefix(start, buf).map_err(|_| KERN_INVALID_ADDRESS)?;
                if round_up(copied as u64, PAGE) != len {
                    return Err(KERN_INVALID_ADDRESS);
                }
                if unsafe { sys::mprotect(ptr, len as usize, sys::PROT_READ) } != 0 {
                    return Err(KERN_NO_SPACE);
                }
                sys::call(sys::nr::MREMAP, [mapping.addr, 0, len, 3, start, 0])
                    .map_err(|_| KERN_NO_SPACE)?;
                space.record(
                    start,
                    len,
                    Region {
                        backing: PageBacking::Shared,
                        file_off: region.file_off + (start - base),
                        ..region
                    },
                );
                mapping
            }
        };
        Ok(Self {
            backing: EntryBacking::Share(Arc::new(mapping)),
            protection: 1,
            data_offset: if preserve_offset { offset } else { 0 },
        })
    }

    pub fn map(
        &self,
        off: u64,
        size: u64,
        mask: u64,
        copy: bool,
        cur: u32,
        max: u32,
    ) -> Result<u64, u32> {
        use super::mach::{
            KERN_INVALID_ARGUMENT, KERN_INVALID_RIGHT, KERN_NO_SPACE, KERN_NOT_SUPPORTED,
            KERN_PROTECTION_FAILURE,
        };
        if (cur | max) & !(7 | 0x40) != 0 {
            return Err(KERN_INVALID_ARGUMENT);
        }
        // VM_PROT_IS_MASK asks for the subset granted by the entry.
        let max = if max & 0x40 != 0 {
            max & self.protection
        } else {
            max
        };
        let cur = if cur & 0x40 != 0 {
            cur & max & self.protection
        } else {
            cur
        };
        if cur & !max != 0 || max & !self.protection != 0 {
            return Err(KERN_INVALID_RIGHT);
        }
        if !copy && max & 2 != 0 {
            // Writable shared views need a common backing across processes.
            return Err(KERN_NOT_SUPPORTED);
        }
        let len = size
            .checked_add(self.data_offset)
            .and_then(|n| n.checked_add(PAGE - 1))
            .ok_or(KERN_INVALID_ARGUMENT)?
            & !(PAGE - 1);
        let align = mask
            .checked_add(1)
            .filter(|a| a.is_power_of_two() && *a <= ARENA_END)
            .ok_or(KERN_INVALID_ARGUMENT)?;
        if size == 0
            || !off.is_multiple_of(PAGE)
            || off.checked_add(len).is_none_or(|e| e > self.page_len())
        {
            return Err(KERN_INVALID_ARGUMENT);
        }
        let mut space = SPACE.lock().unwrap();
        let addr = space.reserve(len, align).ok_or(KERN_NO_SPACE)?;
        let ptr = addr as *mut c_void;
        let live_view = matches!(self.backing, EntryBacking::Share(_)) && !copy;
        match &self.backing {
            EntryBacking::Share(mapping) if live_view => {
                if sys::call(sys::nr::MREMAP, [mapping.addr + off, 0, len, 3, addr, 0]).is_err() {
                    unsafe { sys::munmap(ptr, len as usize) };
                    return Err(KERN_NO_SPACE);
                }
            }
            backing => {
                if unsafe { sys::mprotect(ptr, len as usize, 3) } != 0 {
                    unsafe { sys::munmap(ptr, len as usize) };
                    return Err(KERN_NO_SPACE);
                }
                match backing {
                    EntryBacking::Copy(b) => {
                        super::wr_bytes(addr, &b[off as usize..(off + len) as usize])
                    }
                    EntryBacking::Share(m) => {
                        let dst = unsafe {
                            std::slice::from_raw_parts_mut(ptr.cast::<u8>(), len as usize)
                        };
                        if !safe_read(m.addr + off, dst) {
                            unsafe { sys::munmap(ptr, len as usize) };
                            return Err(super::mach::KERN_INVALID_ADDRESS);
                        }
                    }
                }
            }
        }
        if unsafe { sys::mprotect(ptr, len as usize, cur as i32) } != 0 {
            unsafe { sys::munmap(ptr, len as usize) };
            return Err(KERN_PROTECTION_FAILURE);
        }
        space.record(
            addr,
            len,
            Region {
                len,
                prot: cur as i32,
                max_prot: max as i32,
                path: None,
                file_off: 0,
                backing: if live_view {
                    PageBacking::Shared
                } else {
                    PageBacking::Other
                },
                tag: 0,
            },
        );
        Ok(addr)
    }
}

pub fn protect(addr: u64, len: u64, prot: i32) -> Result<(), i32> {
    update_protection(addr, len, prot, false)
}

pub fn update_protection(addr: u64, len: u64, prot: i32, set_max: bool) -> Result<(), i32> {
    let len = len.checked_add(0xfff).ok_or(22)? & !0xfff;
    if len == 0 {
        return Ok(());
    }
    let mut space = SPACE.lock().unwrap();
    let end = addr.checked_add(len).ok_or(22)?;
    if space.overlapping(addr, end).iter().any(|k| {
        let r = &space.regions[k];
        *k + r.len > addr && prot & !r.max_prot != 0
    }) {
        return Err(13);
    }
    if set_max {
        // Named-entry views carry a protection ceiling. Lowering it also
        // removes any current access it no longer permits.
        for k in space.overlapping(addr, end) {
            let r = space.regions[&k].clone();
            if r.max_prot == 7 || k + r.len <= addr {
                continue;
            }
            let start = k.max(addr);
            let len = (k + r.len).min(end) - start;
            let current = r.prot & prot;
            if unsafe { sys::mprotect(start as *mut c_void, len as usize, current) } != 0 {
                return Err(sys::errno());
            }
            space.record(
                start,
                len,
                Region {
                    len,
                    prot: current,
                    max_prot: prot,
                    file_off: r.file_off + (start - k),
                    ..r
                },
            );
        }
        return Ok(());
    }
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
    // the range is private again
    SHARED
        .lock()
        .unwrap()
        .retain(|&(a, l)| a + l <= addr || a >= addr + len);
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
    super::trap::code_changed(addr, len);
    Ok(())
}

/// Overwrite guest code at `addr` (in one mapped region) with `words`, keeping
/// its protection. Returns whether it was written.
pub fn rewrite_code(addr: u64, words: &[u32]) -> bool {
    let len = words.len() as u64 * 4;
    let space = SPACE.lock().unwrap();
    let Some((start, r)) = space.find(addr) else {
        return false;
    };
    if addr + len > start + r.len {
        return false;
    }
    let page = addr & !(PAGE - 1);
    let span = round_up(addr + len, PAGE) - page;
    let rw = sys::PROT_READ | sys::PROT_WRITE;
    if unsafe { sys::mprotect(page as *mut c_void, span as usize, rw) } != 0 {
        return false;
    }
    for (i, w) in words.iter().enumerate() {
        unsafe { std::ptr::write_volatile((addr as *mut u32).add(i), *w) };
    }
    sys::flush_icache(addr, len);
    unsafe { sys::mprotect(page as *mut c_void, span as usize, host_prot(r.prot)) };
    drop(space);
    super::trap::code_changed(addr, len);
    true
}

pub static PATCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Whether this launch scanned an executable mapping for the rewrite (no
/// cached index yet): it then touched every page of it.
pub static SCANNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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

/// Whether a word is `mrs Xt, TPIDRRO_EL0` or `mrs Xt, TPIDR_EL0`.
fn is_tp_read(w: u32) -> bool {
    (w & 0xFFFF_FFC0) == 0xD53B_D040
}

/// A file's identity for the patch caches: path hash, size and mtime.
fn file_key(path: &str) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(path).ok()?;
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    Some(format!("{h:016x}-{}-{}", md.size(), md.mtime()))
}

/// Offsets of every `mrs` of a thread register in a whole file, built ahead
/// of launches (`sable sim --index-patches`, run by `sable runtime import`):
/// `patch-KEY.idx` in the cache directory, little-endian u64 file offsets in
/// order. A launch that maps part of the file executable takes the offsets in
/// its range instead of reading every page of it.
#[cfg(target_arch = "aarch64")]
fn file_index(dir: &str, key: &str, off: u64, len: u64) -> Option<Vec<u32>> {
    let b = std::fs::read(format!("{dir}/patch-{key}.idx")).ok()?;
    Some(
        b.as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_le_bytes(*c))
            .filter(|&o| o >= off && o < off + len && (o - off).is_multiple_of(4))
            .map(|o| ((o - off) / 4) as u32)
            .collect(),
    )
}

/// Build `patch-KEY.idx` for each file (see `file_index`), reading its
/// executable mappings (a whole file that is not a dyld cache) in 64 MB
/// pieces on all CPUs. Prints one line per file. Exit status 1 if any
/// file could not be indexed.
pub fn index_main(args: &[String]) -> i32 {
    let Some((dir, files)) = args.split_first() else {
        eprintln!("usage: sable sim --index-patches CACHE_DIR FILE...");
        return 2;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("sable: {dir}: {e}");
        return 1;
    }
    let mut status = 0;
    for f in files {
        let t = std::time::Instant::now();
        match index_file(dir, f) {
            Ok((n, bytes, fresh)) => println!(
                "{f}: {n} sites in {} MB of text{} ({:.2} s)",
                bytes >> 20,
                if fresh { "" } else { ", already indexed" },
                t.elapsed().as_secs_f64()
            ),
            Err(e) => {
                eprintln!("sable: indexing {f}: {e}");
                status = 1;
            }
        }
    }
    status
}

fn index_file(dir: &str, file: &str) -> Result<(usize, u64, bool), String> {
    use std::os::unix::fs::FileExt;
    let path = std::fs::canonicalize(file).map_err(|e| e.to_string())?;
    let path = path.to_string_lossy().into_owned();
    let key = file_key(&path).ok_or("cannot stat it")?;
    let out = format!("{dir}/patch-{key}.idx");
    if let Ok(b) = std::fs::metadata(&out) {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        return Ok(((b.len() / 8) as usize, size, false));
    }
    let f = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    const PIECE: u64 = 64 << 20;
    // a dyld shared cache maps only its text executable: read that
    let ranges = exec_ranges(&f, size).unwrap_or_else(|| vec![(0, size)]);
    let pieces: Vec<(u64, u64)> = ranges
        .iter()
        .flat_map(|&(start, len)| {
            (0..len.div_ceil(PIECE)).map(move |i| (start + i * PIECE, PIECE.min(len - i * PIECE)))
        })
        .collect();
    let next = std::sync::atomic::AtomicU64::new(0);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(pieces.len().max(1));
    let mut hits: Vec<u64> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| -> Result<Vec<u64>, String> {
                    let mut buf = vec![0u8; PIECE as usize];
                    let mut found = vec![];
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&(start, n)) = pieces.get(i as usize) else {
                            return Ok(found);
                        };
                        let n = n as usize;
                        f.read_exact_at(&mut buf[..n], start)
                            .map_err(|e| e.to_string())?;
                        for (k, c) in buf[..n].as_chunks::<4>().0.iter().enumerate() {
                            if is_tp_read(u32::from_le_bytes(*c)) {
                                found.push(start + k as u64 * 4);
                            }
                        }
                    }
                })
            })
            .collect();
        let mut all = vec![];
        for w in workers {
            all.extend(w.join().map_err(|_| "a reader panicked".to_string())??);
        }
        Ok::<_, String>(all)
    })?;
    hits.sort_unstable();
    let size = ranges.iter().map(|r| r.1).sum();
    let bytes: Vec<u8> = hits.iter().flat_map(|h| h.to_le_bytes()).collect();
    let tmp = format!("{out}.{}", std::process::id());
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
    Ok((hits.len(), size, true))
}

/// The file ranges a dyld shared cache maps executable, from its header
/// (`dyld_cache_header.mappingOffset/Count`, `dyld_cache_mapping_info`
/// with `initProt & VM_PROT_EXECUTE`); None for any other file.
fn exec_ranges(f: &std::fs::File, size: u64) -> Option<Vec<(u64, u64)>> {
    use std::os::unix::fs::FileExt;
    let mut h = [0u8; 0x18];
    f.read_exact_at(&mut h, 0).ok()?;
    if !h.starts_with(b"dyld_v1") {
        return None;
    }
    let at = u32::from_le_bytes(h[0x10..0x14].try_into().ok()?) as u64;
    let count = u32::from_le_bytes(h[0x14..0x18].try_into().ok()?) as usize;
    if count == 0 || count > 64 {
        return None;
    }
    let mut m = vec![0u8; count * 32];
    f.read_exact_at(&mut m, at).ok()?;
    let out: Vec<(u64, u64)> = m
        .chunks(32)
        .filter(|c| u32::from_le_bytes(c[28..32].try_into().unwrap()) & 4 != 0)
        .map(|c| {
            let len = u64::from_le_bytes(c[8..16].try_into().unwrap());
            let off = u64::from_le_bytes(c[16..24].try_into().unwrap());
            (off, len)
        })
        .filter(|&(off, len)| off.checked_add(len).is_some_and(|e| e <= size) && off % 4 == 0)
        .collect();
    (!out.is_empty()).then_some(out)
}

#[cfg(target_arch = "aarch64")]
pub fn patch_exec(addr: u64, len: u64, path: Option<&str>, off: u64) {
    let file = path.and_then(file_key);
    let key = file.as_ref().map(|f| format!("{f}-{off:x}-{len:x}"));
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
        if let Some(h) = file
            .as_ref()
            .zip(cache_dir.as_ref())
            .and_then(|(f, d)| file_index(d, f, off, len))
        {
            hits = h;
        } else {
            if len > 64 << 20 {
                SCANNED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            for i in 0..words {
                if is_tp_read(unsafe { *base.add(i as usize) }) {
                    hits.push(i as u32);
                }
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
    // svc sites become branches to islands (direct.rs; not with SABLE_TRAP=signal)
    #[cfg(target_arch = "aarch64")]
    super::direct::rewrite(addr, len);
}
