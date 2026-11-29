//! Extract a zip archive (stored and deflated entries) from its central
//! directory. Used for `.zip` and `.ipa` simulator app bundles. Entries that
//! would escape the destination, absolute paths and encrypted entries reject.
use std::path::{Component, Path};

const MAX_TOTAL: u64 = 8 << 30;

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

pub fn extract(data: &[u8], dest: &Path) -> Result<usize, String> {
    let search = data.len().saturating_sub(65_557);
    let eocd = (search..data.len().saturating_sub(21))
        .rev()
        .find(|&i| data[i..].starts_with(b"PK\x05\x06"))
        .ok_or("not a zip archive (no end of central directory)")?;
    let count = u16le(data, eocd + 10)? as usize;
    let mut at = u32le(data, eocd + 16)? as usize;
    if count == 0xffff || at == 0xffff_ffff_usize {
        return Err("zip64 archives are not supported".into());
    }
    let mut total = 0u64;
    let mut written = 0;
    for _ in 0..count {
        if u32le(data, at)? != 0x0201_4b50 {
            return Err("zip central directory is corrupt".into());
        }
        let flags = u16le(data, at + 8)?;
        let method = u16le(data, at + 10)?;
        let crc = u32le(data, at + 16)?;
        let csize = u32le(data, at + 20)? as usize;
        let usize_ = u32le(data, at + 24)? as usize;
        let nlen = u16le(data, at + 28)? as usize;
        let elen = u16le(data, at + 30)? as usize;
        let clen = u16le(data, at + 32)? as usize;
        let attrs = u32le(data, at + 38)?;
        let local = u32le(data, at + 42)? as usize;
        let name = data.get(at + 46..at + 46 + nlen).ok_or("zip truncated")?;
        let name = String::from_utf8_lossy(name).into_owned();
        at += 46 + nlen + elen + clen;
        if flags & 1 != 0 {
            return Err(format!("zip entry {name} is encrypted"));
        }
        let rel = Path::new(&name);
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!("zip entry {name:?} escapes the destination"));
        }
        if name.starts_with("__MACOSX/") {
            continue;
        }
        let target = dest.join(rel);
        if name.ends_with('/') {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if u32le(data, local)? != 0x0403_4b50 {
            return Err(format!("zip local header for {name} is corrupt"));
        }
        let start =
            local + 30 + u16le(data, local + 26)? as usize + u16le(data, local + 28)? as usize;
        let raw = data
            .get(start..start + csize)
            .ok_or("zip entry truncated")?;
        total += usize_ as u64;
        if total > MAX_TOTAL {
            return Err("zip expands beyond 8 GiB".into());
        }
        let bytes = match method {
            0 => raw.to_vec(),
            8 => crate::codec::inflate(raw, usize_)?,
            m => return Err(format!("zip entry {name} uses unsupported method {m}")),
        };
        if bytes.len() != usize_ || crate::codec::crc32(&bytes) != crc {
            return Err(format!("zip entry {name} failed its size/CRC check"));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mode = (attrs >> 16) & 0o170777;
        if mode & 0o170000 == 0o120000 {
            let link = String::from_utf8_lossy(&bytes).into_owned();
            if Path::new(&link).is_absolute() || link.split('/').any(|p| p == "..") {
                return Err(format!("zip symlink {name} -> {link} escapes the bundle"));
            }
            std::os::unix::fs::symlink(&link, &target).map_err(|e| e.to_string())?;
        } else {
            std::fs::write(&target, &bytes).map_err(|e| format!("{}: {e}", target.display()))?;
            if mode & 0o111 != 0 {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
            }
        }
        written += 1;
    }
    Ok(written)
}
