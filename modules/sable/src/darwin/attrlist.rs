//! getattrlist, fgetattrlist and getattrlistat: Darwin's attribute lists, from
//! the host's stat and statfs. Foundation reads file sizes, dates, identities
//! and volume capabilities through them (URL resource values, Core Data's
//! store checks).
//!
//! The reply is a u32 length, then (when asked for) the returned-attributes
//! set, then each requested attribute in bit order within its group (common,
//! volume, directory, file, then the extended common ones when
//! FSOPT_ATTR_CMN_EXTENDED is set), each 4-byte aligned. Variable data (names,
//! paths) follows the fixed part, reached through an attrreference_t
//! {offset from the reference, length}. Directory attributes are returned
//! for directories and file attributes for everything else; with
//! FSOPT_PACK_INVAL_ATTRS the others are packed as zeros and left out of the
//! returned set.

use super::sys::{self, nr};
use super::{Ret, rd_bytes, read_cstr, wr_bytes};

const FSOPT_NOFOLLOW: u64 = 0x1;
const FSOPT_REPORT_FULLSIZE: u64 = 0x4;
const FSOPT_PACK_INVAL_ATTRS: u64 = 0x8;
const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x20;
const AT_FDCWD_LINUX: u64 = (-100i64) as u64;

/// Fixed size of each attribute (bit, bytes); 0 marks an attrreference_t
/// (8 bytes, plus variable data).
const COMMON: &[(u32, usize)] = &[
    (0x1, 0),         // NAME
    (0x2, 4),         // DEVID
    (0x4, 8),         // FSID
    (0x8, 4),         // OBJTYPE
    (0x10, 4),        // OBJTAG
    (0x20, 8),        // OBJID
    (0x40, 8),        // OBJPERMANENTID
    (0x80, 8),        // PAROBJID
    (0x100, 4),       // SCRIPT
    (0x200, 16),      // CRTIME
    (0x400, 16),      // MODTIME
    (0x800, 16),      // CHGTIME
    (0x1000, 16),     // ACCTIME
    (0x2000, 16),     // BKUPTIME
    (0x4000, 32),     // FNDRINFO
    (0x8000, 4),      // OWNERID
    (0x10000, 4),     // GRPID
    (0x20000, 4),     // ACCESSMASK
    (0x40000, 4),     // FLAGS
    (0x80000, 4),     // GEN_COUNT
    (0x100000, 4),    // DOCUMENT_ID
    (0x200000, 4),    // USERACCESS
    (0x400000, 0),    // EXTENDED_SECURITY
    (0x800000, 16),   // UUID
    (0x1000000, 16),  // GRPUUID
    (0x2000000, 8),   // FILEID
    (0x4000000, 8),   // PARENTID
    (0x8000000, 0),   // FULLPATH
    (0x10000000, 16), // ADDEDTIME
    (0x20000000, 4),  // ERROR
    (0x40000000, 4),  // DATA_PROTECT_FLAGS
];
const VOLUME: &[(u32, usize)] = &[
    (0x1, 4),         // FSTYPE
    (0x2, 4),         // SIGNATURE
    (0x4, 8),         // SIZE
    (0x8, 8),         // SPACEFREE
    (0x10, 8),        // SPACEAVAIL
    (0x20, 8),        // MINALLOCATION
    (0x40, 8),        // ALLOCATIONCLUMP
    (0x80, 4),        // IOBLOCKSIZE
    (0x100, 4),       // OBJCOUNT
    (0x200, 4),       // FILECOUNT
    (0x400, 4),       // DIRCOUNT
    (0x800, 4),       // MAXOBJCOUNT
    (0x1000, 0),      // MOUNTPOINT
    (0x2000, 0),      // NAME
    (0x4000, 4),      // MOUNTFLAGS
    (0x8000, 0),      // MOUNTEDDEVICE
    (0x10000, 8),     // ENCODINGSUSED
    (0x20000, 32),    // CAPABILITIES
    (0x40000, 16),    // UUID
    (0x400000, 0),    // FSTYPENAME
    (0x800000, 4),    // FSSUBTYPE
    (0x10000000, 8),  // QUOTA_SIZE
    (0x20000000, 8),  // RESERVED_SIZE
    (0x40000000, 40), // ATTRIBUTES
];
const DIR: &[(u32, usize)] = &[
    (0x1, 4),  // LINKCOUNT
    (0x2, 4),  // ENTRYCOUNT
    (0x4, 4),  // MOUNTSTATUS
    (0x8, 8),  // ALLOCSIZE
    (0x10, 4), // IOBLOCKSIZE
    (0x20, 8), // DATALENGTH
];
const FILE: &[(u32, usize)] = &[
    (0x1, 4),     // LINKCOUNT
    (0x2, 8),     // TOTALSIZE
    (0x4, 8),     // ALLOCSIZE
    (0x8, 4),     // IOBLOCKSIZE
    (0x10, 4),    // CLUMPSIZE
    (0x20, 4),    // DEVTYPE
    (0x40, 4),    // FILETYPE
    (0x80, 4),    // FORKCOUNT
    (0x100, 0),   // FORKLIST
    (0x200, 8),   // DATALENGTH
    (0x400, 8),   // DATAALLOCSIZE
    (0x800, 64),  // DATAEXTENTS
    (0x1000, 8),  // RSRCLENGTH
    (0x2000, 8),  // RSRCALLOCSIZE
    (0x4000, 64), // RSRCEXTENTS
];
const CMN_EXT: &[(u32, usize)] = &[
    (0x4, 0),    // RELPATH
    (0x8, 8),    // PRIVATESIZE
    (0x10, 8),   // LINKID
    (0x20, 0),   // NOFIRMLINKPATH
    (0x40, 4),   // REALDEVID
    (0x80, 8),   // REALFSID
    (0x100, 8),  // CLONEID
    (0x200, 8),  // EXT_FLAGS
    (0x400, 8),  // RECURSIVE_GENCOUNT
    (0x800, 8),  // ATTRIBUTION_TAG
    (0x1000, 4), // CLONE_REFCNT
];

/// The object: its stat (generic aarch64 layout), its path, and its volume.
struct Obj {
    st: [u8; 128],
    path: String,
    parent_ino: u64,
    fs: [u64; 16],
}

impl Obj {
    fn u32at(&self, o: usize) -> u32 {
        u32::from_le_bytes(self.st[o..o + 4].try_into().unwrap())
    }
    fn u64at(&self, o: usize) -> u64 {
        u64::from_le_bytes(self.st[o..o + 8].try_into().unwrap())
    }
    fn mode(&self) -> u32 {
        self.u32at(16)
    }
    fn is_dir(&self) -> bool {
        self.mode() & 0o170000 == 0o040000
    }
    fn objtype(&self) -> u32 {
        match self.mode() & 0o170000 {
            0o100000 => 1,
            0o040000 => 2,
            0o060000 => 3,
            0o020000 => 4,
            0o120000 => 5,
            0o140000 => 6,
            0o010000 => 7,
            _ => 0,
        }
    }
    fn time(&self, o: usize) -> [u8; 16] {
        let mut t = [0u8; 16];
        t[..8].copy_from_slice(&self.u64at(o).to_le_bytes());
        t[8..].copy_from_slice(&self.u64at(o + 8).to_le_bytes());
        t
    }
    fn name(&self) -> String {
        match self.path.rsplit('/').next() {
            Some("") | None => "/".into(),
            Some(n) => n.into(),
        }
    }
}

fn stat_path(dfd: u64, path: &str, nofollow: bool) -> Result<[u8; 128], i32> {
    let c = std::ffi::CString::new(path).map_err(|_| 22)?;
    let mut st = [0u8; 128];
    let flags = if nofollow { 0x100 } else { 0 };
    sys::stat_generic(
        nr::NEWFSTATAT,
        [dfd, c.as_ptr() as u64, 0, flags, 0, 0],
        &mut st,
    )
    .map_err(super::bsd::errno)?;
    Ok(st)
}

fn object(fd: Option<u64>, dfd: u64, path: Option<String>, nofollow: bool) -> Result<Obj, i32> {
    let (st, full) = match (fd, path) {
        (Some(fd), _) => {
            let mut st = [0u8; 128];
            sys::stat_generic(nr::FSTAT, [fd, 0, 0, 0, 0, 0], &mut st)
                .map_err(super::bsd::errno)?;
            (st, super::mem::fd_path(fd as i32).unwrap_or_default())
        }
        (None, Some(p)) => {
            let st = stat_path(dfd, &p, nofollow)?;
            let base = if p.starts_with('/') {
                String::new()
            } else if dfd == AT_FDCWD_LINUX {
                std::env::current_dir()
                    .map(|d| d.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                super::mem::fd_path(dfd as i32).unwrap_or_default()
            };
            let joined = if base.is_empty() {
                p
            } else {
                format!("{base}/{p}")
            };
            let full = std::fs::canonicalize(&joined)
                .map(|x| x.to_string_lossy().into_owned())
                .unwrap_or(joined);
            (st, full)
        }
        (None, None) => return Err(14),
    };
    let parent = match full.rsplit_once('/') {
        Some(("", _)) => "/".to_string(),
        Some((d, _)) => d.to_string(),
        None => ".".to_string(),
    };
    let parent_ino = stat_path(AT_FDCWD_LINUX, &parent, false)
        .map(|s| u64::from_le_bytes(s[8..16].try_into().unwrap()))
        .unwrap_or(0);
    let mut fs = [0u64; 16];
    let c = std::ffi::CString::new(if full.is_empty() {
        "/".into()
    } else {
        full.clone()
    })
    .map_err(|_| 22)?;
    let _ = sys::call(
        nr::STATFS,
        [c.as_ptr() as u64, fs.as_mut_ptr() as u64, 0, 0, 0, 0],
    );
    Ok(Obj {
        st,
        path: full,
        parent_ino,
        fs,
    })
}

/// The reply being built: fixed part, then variable data.
struct Pack {
    fixed: Vec<u8>,
    var: Vec<(usize, Vec<u8>)>, // (offset of the attrreference in fixed, data)
}

impl Pack {
    fn put(&mut self, b: &[u8]) {
        self.fixed.extend_from_slice(b);
        while !self.fixed.len().is_multiple_of(4) {
            self.fixed.push(0);
        }
    }
    fn reference(&mut self, data: Vec<u8>) {
        self.var.push((self.fixed.len(), data));
        self.put(&[0u8; 8]);
    }
    fn finish(mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.fixed);
        for (at, data) in self.var {
            let off = out.len() - at;
            out[at..at + 4].copy_from_slice(&(off as u32).to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&data);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        let n = out.len() as u32;
        out[..4].copy_from_slice(&n.to_le_bytes());
        out
    }
}

fn cstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

/// One attribute's value, or None when Sable has none for it.
fn common(o: &Obj, bit: u32) -> Option<Vec<u8>> {
    let ino = o.u64at(8);
    Some(match bit {
        0x2 => (o.u64at(0) as u32).to_le_bytes().to_vec(),
        0x4 => [(o.u64at(0) as u32).to_le_bytes(), [0; 4]].concat(),
        0x8 => o.objtype().to_le_bytes().to_vec(),
        0x10 => 0u32.to_le_bytes().to_vec(),
        0x20 | 0x40 => [(ino as u32).to_le_bytes(), [0; 4]].concat(),
        0x80 => [(o.parent_ino as u32).to_le_bytes(), [0; 4]].concat(),
        0x100 => 0u32.to_le_bytes().to_vec(),
        0x200 => o.time(104).to_vec(), // no birth time on the host: the change time
        0x400 => o.time(88).to_vec(),
        0x800 => o.time(104).to_vec(),
        0x1000 => o.time(72).to_vec(),
        0x2000 => vec![0; 16],
        0x4000 => vec![0; 32],
        0x8000 => o.u32at(24).to_le_bytes().to_vec(),
        0x10000 => o.u32at(28).to_le_bytes().to_vec(),
        0x20000 => o.mode().to_le_bytes().to_vec(),
        0x40000 | 0x80000 | 0x100000 => 0u32.to_le_bytes().to_vec(),
        0x200000 => {
            let c = std::ffi::CString::new(o.path.clone()).ok()?;
            let mut m = 0u32;
            for (bitv, mode) in [(4u32, 4u64), (2, 2), (1, 1)] {
                if sys::call(
                    nr::FACCESSAT,
                    [AT_FDCWD_LINUX, c.as_ptr() as u64, mode, 0, 0, 0],
                )
                .is_ok()
                {
                    m |= bitv;
                }
            }
            m.to_le_bytes().to_vec()
        }
        0x2000000 => ino.to_le_bytes().to_vec(),
        0x4000000 => o.parent_ino.to_le_bytes().to_vec(),
        0x10000000 => o.time(104).to_vec(),
        0x20000000 | 0x40000000 => 0u32.to_le_bytes().to_vec(),
        _ => return None,
    })
}

fn volume(o: &Obj, bit: u32) -> Option<Vec<u8>> {
    let (bsize, blocks, bfree, bavail, files, ffree) =
        (o.fs[1], o.fs[2], o.fs[3], o.fs[4], o.fs[5], o.fs[6]);
    Some(match bit {
        0x1 => 0x1au32.to_le_bytes().to_vec(),
        0x2 => 0x4244u32.to_le_bytes().to_vec(),
        0x4 => (blocks * bsize).to_le_bytes().to_vec(),
        0x8 => (bfree * bsize).to_le_bytes().to_vec(),
        0x10 => (bavail * bsize).to_le_bytes().to_vec(),
        0x20 | 0x40 => bsize.to_le_bytes().to_vec(),
        0x80 => (bsize as u32).to_le_bytes().to_vec(),
        0x100 | 0x200 => ((files - ffree) as u32).to_le_bytes().to_vec(),
        0x400 => 0u32.to_le_bytes().to_vec(),
        0x800 => (files as u32).to_le_bytes().to_vec(),
        0x4000 => (0x1000u32 | 0x0080_0000).to_le_bytes().to_vec(),
        0x10000 => 0u64.to_le_bytes().to_vec(),
        0x20000 => {
            // vol_capabilities_attr_t: capabilities[format, interfaces, 0, 0], then valid[]
            let fmt: u32 = 0x1
                | 0x2
                | 0x4
                | 0x8
                | 0x10
                | 0x40
                | 0x80
                | 0x100
                | 0x200
                | 0x400
                | 0x800
                | 0x2000
                | 0x20000;
            let ifc: u32 = 0x2 | 0x100 | 0x200 | 0x800 | 0x4000;
            let mut v = Vec::new();
            for x in [fmt, ifc, 0, 0, 0x07ff_ffff, 0x001f_ffff, 0, 0] {
                v.extend_from_slice(&x.to_le_bytes());
            }
            v
        }
        0x40000 => vec![0; 16],
        // ATTR_VOL_SPACEUSED: an off_t (a 4-byte zero here shifted every
        // later attribute and made df report nothing used)
        0x800000 => ((blocks - bfree) * bsize).to_le_bytes().to_vec(),
        0x10000000 | 0x20000000 => 0u64.to_le_bytes().to_vec(),
        0x40000000 => {
            // vol_attributes_attr_t: the attribute sets Sable fills, natively and valid
            let set: [u32; 5] = [0x7fff_ffff, 0x4086_7fff, 0x3f, 0x77ff, 0];
            let mut v = Vec::new();
            for _ in 0..2 {
                for x in set {
                    v.extend_from_slice(&x.to_le_bytes());
                }
            }
            v
        }
        _ => return None,
    })
}

fn dir(o: &Obj, bit: u32) -> Option<Vec<u8>> {
    Some(match bit {
        0x1 => o.u32at(20).to_le_bytes().to_vec(),
        0x2 => {
            let n = std::fs::read_dir(&o.path).map(|d| d.count()).unwrap_or(0) as u32;
            n.to_le_bytes().to_vec()
        }
        0x4 => 0u32.to_le_bytes().to_vec(),
        0x8 => (o.u64at(64) * 512).to_le_bytes().to_vec(),
        0x10 => o.u32at(56).to_le_bytes().to_vec(),
        0x20 => o.u64at(48).to_le_bytes().to_vec(),
        _ => return None,
    })
}

fn file(o: &Obj, bit: u32) -> Option<Vec<u8>> {
    let (size, alloc) = (o.u64at(48), o.u64at(64) * 512);
    Some(match bit {
        0x1 => o.u32at(20).to_le_bytes().to_vec(),
        0x2 | 0x200 => size.to_le_bytes().to_vec(),
        0x4 | 0x400 => alloc.to_le_bytes().to_vec(),
        0x8 | 0x10 => o.u32at(56).to_le_bytes().to_vec(),
        0x20 => (o.u64at(32) as u32).to_le_bytes().to_vec(),
        0x40 => 0u32.to_le_bytes().to_vec(),
        0x80 => 1u32.to_le_bytes().to_vec(),
        0x1000 | 0x2000 => 0u64.to_le_bytes().to_vec(),
        0x800 | 0x4000 => vec![0; 64],
        _ => return None,
    })
}

fn cmn_ext(o: &Obj, bit: u32) -> Option<Vec<u8>> {
    Some(match bit {
        0x8 => 0u64.to_le_bytes().to_vec(),
        0x10 => o.u64at(8).to_le_bytes().to_vec(),
        0x40 => (o.u64at(0) as u32).to_le_bytes().to_vec(),
        0x80 => [(o.u64at(0) as u32).to_le_bytes(), [0; 4]].concat(),
        0x100 | 0x200 | 0x400 | 0x800 => 0u64.to_le_bytes().to_vec(),
        0x1000 => 1u32.to_le_bytes().to_vec(),
        _ => return None,
    })
}

/// Pack one group. `applies` false: the group does not apply to this object
/// (file attributes of a directory, or the reverse).
fn group(
    p: &mut Pack,
    req: u32,
    table: &[(u32, usize)],
    applies: bool,
    pack_inval: bool,
    value: &dyn Fn(u32) -> Option<Vec<u8>>,
    reference: &dyn Fn(u32) -> Option<Vec<u8>>,
) -> u32 {
    let mut returned = 0;
    for &(bit, size) in table {
        if req & bit == 0 {
            continue;
        }
        if size == 0 {
            match reference(bit).filter(|_| applies) {
                Some(d) => {
                    p.reference(d);
                    returned |= bit;
                }
                None if pack_inval => p.reference(Vec::new()),
                None => {}
            }
            continue;
        }
        match value(bit).filter(|_| applies) {
            Some(v) => {
                p.put(&v[..size.min(v.len())]);
                returned |= bit;
            }
            None if pack_inval => p.put(&vec![0u8; size]),
            None => {}
        }
    }
    returned
}

fn pack(o: &Obj, attrs: [u32; 5], options: u64) -> Vec<u8> {
    let inval = options & FSOPT_PACK_INVAL_ATTRS != 0;
    let mut p = Pack {
        fixed: vec![0u8; 4],
        var: Vec::new(),
    };
    let want_returned = attrs[0] & 0x8000_0000 != 0;
    if want_returned {
        p.put(&[0u8; 20]);
    }
    let name = o.name();
    let path = o.path.clone();
    let mut ret = [0u32; 5];
    ret[0] = group(
        &mut p,
        attrs[0] & 0x7fff_ffff,
        COMMON,
        true,
        inval,
        &|b| common(o, b),
        &|b| match b {
            0x1 => Some(cstr(&name)),
            0x8000000 => Some(cstr(&path)),
            _ => None,
        },
    );
    if attrs[1] != 0 {
        ret[1] = group(
            &mut p,
            attrs[1],
            VOLUME,
            true,
            inval,
            &|b| volume(o, b),
            &|b| match b {
                0x1000 => Some(cstr("/")),
                0x2000 => Some(cstr("Data")),
                0x8000 => Some(cstr("/dev/disk1s1")),
                0x400000 => Some(cstr("apfs")),
                _ => None,
            },
        );
        if ret[1] != 0 || inval {
            ret[1] |= 0x8000_0000; // ATTR_VOL_INFO
        }
    }
    ret[2] = group(
        &mut p,
        attrs[2],
        DIR,
        o.is_dir(),
        inval,
        &|b| dir(o, b),
        &|_| None,
    );
    ret[3] = group(
        &mut p,
        attrs[3],
        FILE,
        !o.is_dir(),
        inval,
        &|b| file(o, b),
        &|_| None,
    );
    if options & FSOPT_ATTR_CMN_EXTENDED != 0 {
        ret[4] = group(
            &mut p,
            attrs[4],
            CMN_EXT,
            true,
            inval,
            &|b| cmn_ext(o, b),
            &|b| match b {
                0x4 => Some(cstr(&name)),
                0x20 => Some(cstr(&path)),
                _ => None,
            },
        );
    }
    if want_returned {
        ret[0] |= 0x8000_0000;
        let mut set = Vec::new();
        for x in ret {
            set.extend_from_slice(&x.to_le_bytes());
        }
        p.fixed[4..24].copy_from_slice(&set);
    }
    p.finish()
}

fn reply(o: Obj, alist: u64, buf: u64, size: u64, options: u64) -> Ret {
    let a = rd_bytes(alist, 24);
    if u16::from_le_bytes([a[0], a[1]]) != 5 {
        return Ret::Err(22);
    }
    let attrs: [u32; 5] =
        std::array::from_fn(|i| u32::from_le_bytes(a[4 + i * 4..8 + i * 4].try_into().unwrap()));
    let mut out = pack(&o, attrs, options);
    let full = out.len();
    let n = full.min(size as usize);
    if n < 4 {
        return Ret::Err(34); // ERANGE: not even the length fits
    }
    let reported = if options & FSOPT_REPORT_FULLSIZE != 0 {
        full
    } else {
        n
    };
    out[..4].copy_from_slice(&(reported as u32).to_le_bytes());
    wr_bytes(buf, &out[..n]);
    Ret::Ok(0)
}

/// getattrlist(path, alist, buf, size, options)
pub fn getattrlist(a: &[u64; 8]) -> Ret {
    let nofollow = a[4] & FSOPT_NOFOLLOW != 0;
    match object(None, AT_FDCWD_LINUX, Some(read_cstr(a[0])), nofollow) {
        Ok(o) => reply(o, a[1], a[2], a[3], a[4]),
        Err(e) => Ret::Err(e),
    }
}

/// fgetattrlist(fd, alist, buf, size, options)
pub fn fgetattrlist(a: &[u64; 8]) -> Ret {
    match object(Some(a[0]), 0, None, false) {
        Ok(o) => reply(o, a[1], a[2], a[3], a[4]),
        Err(e) => Ret::Err(e),
    }
}

/// getattrlistat(dirfd, path, alist, buf, size, options)
pub fn getattrlistat(a: &[u64; 8], dirfd: u64) -> Ret {
    let nofollow = a[5] & FSOPT_NOFOLLOW != 0;
    match object(None, dirfd, Some(read_cstr(a[1])), nofollow) {
        Ok(o) => reply(o, a[2], a[3], a[4], a[5]),
        Err(e) => Ret::Err(e),
    }
}
