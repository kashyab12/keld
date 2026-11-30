//! File identities recorded in a simulator dyld shared cache.
//!
//! iOS 27 runtimes ship their cache inside the runtime root, and its image
//! records carry no file identity (mtime and inode are 0). Earlier runtimes
//! (iOS 26 and before) ship no cache: CoreSimulator builds one on the Mac
//! from the runtime's dylibs, and each image record keeps the mtime and inode
//! of the dylib it came from. dyld_sim stats every dylib it is asked for and
//! uses the cached copy only if both match; otherwise it loads the file from
//! disk, which the Simulator never does (and Foundation then recurses into a
//! CoreFoundation that is not the cache's until the stack runs out).
//!
//! A runtime mounted into a container or copied to another host keeps its
//! mtimes but not its inodes, so as the host's file system Sable reports the
//! identity the cache recorded for each runtime dylib it holds.

use std::collections::HashMap;
use std::sync::OnceLock;

static IDS: OnceLock<(String, HashMap<String, (u64, u64)>)> = OnceLock::new();

/// Read the image records of `dir/dyld_sim_shared_cache_arm64`. Records with
/// no identity (iOS 27 caches) are skipped. Returns how many have one.
pub fn load(dir: &str, root: &str) -> Result<usize, String> {
    use std::io::{Read, Seek, SeekFrom};
    let path = format!("{dir}/dyld_sim_shared_cache_arm64");
    let mut f = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
    let mut h = [0u8; 0x200];
    f.read_exact(&mut h).map_err(|e| format!("{path}: {e}"))?;
    if !h.starts_with(b"dyld_v1") {
        return Err(format!("{path}: not a dyld shared cache"));
    }
    let u32at = |o: usize| u32::from_le_bytes(h[o..o + 4].try_into().unwrap()) as u64;
    let mapping_offset = u32at(0x10);
    // imagesOffset/imagesCount moved to 0x1c0 when the header grew past it
    let (off, count) = if mapping_offset >= 0x1c8 {
        (u32at(0x1c0), u32at(0x1c4))
    } else {
        (u32at(0x18), u32at(0x1c))
    };
    if count > 100_000 {
        return Err(format!("{path}: implausible image count {count}"));
    }
    let mut recs = vec![0u8; count as usize * 32];
    f.seek(SeekFrom::Start(off))
        .and_then(|_| f.read_exact(&mut recs))
        .map_err(|e| format!("{path}: image records: {e}"))?;
    let mut ids = HashMap::new();
    let mut name = Vec::new();
    for r in recs.as_chunks::<32>().0 {
        let q = |o: usize| u64::from_le_bytes(r[o..o + 8].try_into().unwrap());
        let (mtime, inode) = (q(8), q(16));
        if mtime == 0 && inode == 0 {
            continue;
        }
        let at = u32::from_le_bytes(r[24..28].try_into().unwrap()) as u64;
        name.resize(1024, 0);
        f.seek(SeekFrom::Start(at))
            .and_then(|_| f.read(&mut name))
            .map_err(|e| format!("{path}: image path: {e}"))?;
        let n = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        let p = String::from_utf8_lossy(&name[..n]).into_owned();
        ids.insert(format!("{root}{p}"), (mtime, inode));
    }
    let n = ids.len();
    let _ = IDS.set((root.to_string(), ids));
    Ok(n)
}

/// After a successful stat of `path` into the Darwin `struct stat` at `buf`:
/// give a runtime dylib the inode and mtime its cache recorded.
pub fn fix_stat(path: &str, buf: u64) {
    let Some((root, ids)) = IDS.get() else { return };
    if !path.starts_with(root.as_str()) {
        return;
    }
    if let Some(&(mtime, inode)) = ids.get(path) {
        super::wr64(buf + 8, inode); // st_ino
        super::wr64(buf + 48, mtime); // st_mtimespec.tv_sec
        super::wr64(buf + 56, 0);
    }
}
