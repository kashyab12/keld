//! Extract a zip archive (stored and deflated entries) from its central
//! directory, for `.zip` and `.ipa` simulator app bundles. Archives come from
//! untrusted clients, so every limit is explicit:
//!
//! - at most [`MAX_ENTRIES`] entries, [`MAX_TOTAL`] bytes expanded in all,
//!   [`MAX_ENTRY`] per entry, and an expansion ratio of [`MAX_RATIO`] for any
//!   entry over 1 MiB (zip bombs);
//! - entries may not overlap in the file (quine/overlap bombs) or repeat names;
//! - names must be relative, without `..`, NUL or backslashes (traversal);
//! - symlinks must be relative and stay inside the bundle, and nothing is
//!   written through a symlink the archive created;
//! - files are created exclusively (never through an existing path), with
//!   mode 0644 or 0755 only; zip64, encryption and other methods reject.
use std::collections::BTreeSet;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};

pub const MAX_ENTRIES: usize = 100_000;
pub const MAX_TOTAL: u64 = 8 << 30;
pub const MAX_ENTRY: u64 = 2 << 30;
pub const MAX_RATIO: u64 = 1000;
const MAX_NAME: usize = 1024;

fn u16le(b: &[u8], at: usize) -> Result<u16, String> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| "zip truncated".into())
}
fn u32le(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
        .ok_or_else(|| "zip truncated".into())
}

fn read_at(f: &File, at: u64, len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    f.read_exact_at(&mut buf, at)
        .map_err(|_| "zip truncated".to_string())?;
    Ok(buf)
}

/// Check a member name and return it as a relative path.
pub fn safe_name(name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.len() > MAX_NAME
        || name.contains(['\0', '\\'])
        || name.starts_with('/')
    {
        return Err(format!(
            "zip entry name {name:?} is not a safe relative path"
        ));
    }
    let rel = Path::new(name.trim_end_matches('/'));
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!("zip entry {name:?} escapes the destination"));
    }
    Ok(rel.to_path_buf())
}

/// A symlink target stays inside the bundle: relative, no `..`.
pub fn safe_link(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= MAX_NAME
        && !target.starts_with('/')
        && !target.contains('\0')
        && Path::new(target)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

struct Entry {
    name: String,
    rel: PathBuf,
    method: u16,
    crc: u32,
    csize: u64,
    usize_: u64,
    mode: u32,
    local: u64,
}

pub fn extract_file(file: &File, dest: &Path) -> Result<usize, String> {
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let tail_len = size.min(65_557) as usize;
    let tail = read_at(file, size - tail_len as u64, tail_len)?;
    let eocd = (0..tail_len.saturating_sub(21))
        .rev()
        .find(|&i| tail[i..].starts_with(b"PK\x05\x06"))
        .ok_or("not a zip archive (no end of central directory)")?;
    let disk = u16le(&tail, eocd + 4)?;
    let cd_disk = u16le(&tail, eocd + 6)?;
    let on_disk = u16le(&tail, eocd + 8)? as usize;
    let count = u16le(&tail, eocd + 10)? as usize;
    let cd_size = u32le(&tail, eocd + 12)? as u64;
    let cd_at = u32le(&tail, eocd + 16)? as u64;
    if count == 0xffff || cd_at == 0xffff_ffff || cd_size == 0xffff_ffff {
        return Err("zip64 archives are not supported".into());
    }
    if disk != 0 || cd_disk != 0 || on_disk != count {
        return Err("multi-disk zip archives are not supported".into());
    }
    if count > MAX_ENTRIES {
        return Err(format!("zip has {count} entries (limit {MAX_ENTRIES})"));
    }
    if cd_at.checked_add(cd_size).is_none_or(|e| e > size) || cd_size > 64 << 20 {
        return Err("zip central directory is out of range".into());
    }
    let cd = read_at(file, cd_at, cd_size as usize)?;
    let mut at = 0usize;
    let mut entries = Vec::with_capacity(count);
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    for _ in 0..count {
        if u32le(&cd, at)? != 0x0201_4b50 {
            return Err("zip central directory is corrupt".into());
        }
        let flags = u16le(&cd, at + 8)?;
        let method = u16le(&cd, at + 10)?;
        let crc = u32le(&cd, at + 16)?;
        let csize = u32le(&cd, at + 20)? as u64;
        let usize_ = u32le(&cd, at + 24)? as u64;
        let nlen = u16le(&cd, at + 28)? as usize;
        let elen = u16le(&cd, at + 30)? as usize;
        let clen = u16le(&cd, at + 32)? as usize;
        let attrs = u32le(&cd, at + 38)?;
        let local = u32le(&cd, at + 42)? as u64;
        let raw = cd.get(at + 46..at + 46 + nlen).ok_or("zip truncated")?;
        at += 46 + nlen + elen + clen;
        let name = String::from_utf8(raw.to_vec()).map_err(|_| "zip entry name is not UTF-8")?;
        if flags & 1 != 0 {
            return Err(format!("zip entry {name} is encrypted"));
        }
        if name.starts_with("__MACOSX/") {
            continue;
        }
        let rel = safe_name(&name)?;
        if !names.insert(rel.clone()) {
            return Err(format!("zip has two entries named {name}"));
        }
        if !matches!(method, 0 | 8) {
            return Err(format!("zip entry {name} uses unsupported method {method}"));
        }
        if usize_ > MAX_ENTRY {
            return Err(format!(
                "zip entry {name} expands to {usize_} bytes (limit {MAX_ENTRY})"
            ));
        }
        if usize_ > 1 << 20 && usize_ / csize.max(1) > MAX_RATIO {
            return Err(format!(
                "zip entry {name} expands {}x: refusing a likely zip bomb",
                usize_ / csize.max(1)
            ));
        }
        if method == 0 && csize != usize_ {
            return Err(format!("stored zip entry {name} has mismatched sizes"));
        }
        total += usize_;
        if total > MAX_TOTAL {
            return Err(format!("zip expands beyond {MAX_TOTAL} bytes"));
        }
        entries.push(Entry {
            name,
            rel,
            method,
            crc,
            csize,
            usize_,
            mode: (attrs >> 16) & 0o170777,
            local,
        });
    }
    // Each entry's data range; ranges may not overlap each other or the
    // central directory.
    let mut ranges = Vec::with_capacity(entries.len());
    let mut starts = Vec::with_capacity(entries.len());
    for e in &entries {
        let head = read_at(file, e.local, 30)?;
        if u32le(&head, 0)? != 0x0403_4b50 {
            return Err(format!("zip local header for {} is corrupt", e.name));
        }
        let start = e.local + 30 + u16le(&head, 26)? as u64 + u16le(&head, 28)? as u64;
        let end = start
            .checked_add(e.csize)
            .ok_or("zip entry size overflow")?;
        if end > cd_at {
            return Err(format!(
                "zip entry {} overlaps the central directory",
                e.name
            ));
        }
        ranges.push((e.local, end));
        starts.push(start);
    }
    ranges.sort();
    if ranges.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err("zip entries overlap: refusing a likely zip bomb".into());
    }
    let mut links: Vec<PathBuf> = Vec::new();
    let mut written = 0;
    for (e, start) in entries.iter().zip(starts) {
        if links.iter().any(|l| e.rel.starts_with(l)) {
            return Err(format!(
                "zip entry {} is inside a symlink the archive created",
                e.name
            ));
        }
        let target = dest.join(&e.rel);
        if e.name.ends_with('/') {
            std::fs::create_dir_all(&target).map_err(|err| err.to_string())?;
            continue;
        }
        let raw = read_at(file, start, e.csize as usize)?;
        let bytes = if e.method == 0 {
            raw
        } else {
            crate::codec::inflate(&raw, e.usize_ as usize)
                .map_err(|err| format!("zip entry {}: {err}", e.name))?
        };
        if bytes.len() as u64 != e.usize_ || crate::codec::crc32(&bytes) != e.crc {
            return Err(format!("zip entry {} failed its size/CRC check", e.name));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        if e.mode & 0o170000 == 0o120000 {
            let link = String::from_utf8(bytes)
                .map_err(|_| format!("zip symlink {} is not UTF-8", e.name))?;
            if !safe_link(&link) {
                return Err(format!(
                    "zip symlink {} -> {link} escapes the bundle",
                    e.name
                ));
            }
            std::os::unix::fs::symlink(&link, &target)
                .map_err(|err| format!("{}: {err}", target.display()))?;
            links.push(e.rel.clone());
        } else {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mode = if e.mode & 0o111 != 0 { 0o755 } else { 0o644 };
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(&target)
                .map_err(|err| format!("{}: {err}", target.display()))?;
            f.write_all(&bytes).map_err(|err| err.to_string())?;
        }
        written += 1;
    }
    Ok(written)
}

/// Extract from memory (via a temporary file; used by tests and the fuzzer).
pub fn extract(data: &[u8], dest: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let tmp = dest.with_extension(format!("zip-{}", crate::store::random_hex(4)));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    let r = File::open(&tmp)
        .map_err(|e| e.to_string())
        .and_then(|f| extract_file(&f, dest));
    let _ = std::fs::remove_file(&tmp);
    r
}
