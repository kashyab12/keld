//! What a process's code signature says about it, read from its main
//! executable: the signing identifier (the CodeDirectory's) and the
//! entitlements. A simulator build carries its entitlements in the
//! `__TEXT,__entitlements` section (the Mac's kernel does not hold iOS
//! entitlements), which is what the runtime's own frameworks read in
//! process; daemons ask the kernel for a client's (csops_audittoken).

use std::sync::OnceLock;

#[derive(Clone, Debug, Default)]
pub struct Identity {
    /// the signing identifier (for an ad-hoc signed app, usually its bundle id)
    pub identifier: String,
    /// the entitlements plist (XML), empty when there are none
    pub entitlements: Vec<u8>,
    /// the CodeDirectory hash (SHA-256, truncated to 20 bytes)
    pub cdhash: Option<[u8; 20]>,
}

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u32be(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// The arm64 slice of a thin or fat Mach-O.
fn slice(b: &[u8]) -> Option<&[u8]> {
    match u32be(b, 0)? {
        0xcafe_babe => {
            let n = u32be(b, 4)? as usize;
            for k in 0..n.min(16) {
                let o = 8 + k * 20;
                if u32be(b, o)? == 0x0100_000c {
                    // CPU_TYPE_ARM64
                    let off = u32be(b, o + 8)? as usize;
                    let size = u32be(b, o + 12)? as usize;
                    return b.get(off..off.checked_add(size)?);
                }
            }
            None
        }
        _ if u32le(b, 0)? == 0xfeed_facf => Some(b),
        _ => None,
    }
}

fn text_entitlements<'a>(cmd: &[u8], image: &'a [u8]) -> Option<&'a [u8]> {
    if !cmd.get(8..24)?.starts_with(b"__TEXT\0") {
        return None;
    }
    let count = u32le(cmd, 64)? as usize;
    let sections = cmd.get(72..)?.get(..count.checked_mul(80)?)?;
    for sect in sections.chunks_exact(80) {
        if sect[..16].starts_with(b"__entitlements\0") && sect[16..32].starts_with(b"__TEXT\0") {
            let size = u64::from_le_bytes(sect[40..48].try_into().ok()?) as usize;
            let off = u32le(sect, 48)? as usize;
            return image.get(off..off.checked_add(size)?);
        }
    }
    None
}

fn signature(id: &mut Identity, sb: &[u8]) -> Option<()> {
    if u32be(sb, 0)? != 0xfade_0cc0 {
        return None;
    }
    let sb = sb.get(..u32be(sb, 4)? as usize)?;
    let count = u32be(sb, 8)? as usize;
    let index = sb.get(12..)?.get(..count.checked_mul(8)?)?;
    for entry in index.chunks_exact(8) {
        let blob = sb.get(u32be(entry, 4)? as usize..)?;
        let blob = blob.get(..u32be(blob, 4)? as usize)?;
        match (u32be(entry, 0)?, u32be(blob, 0)?) {
            (0 | 0x1000..=0x1004, 0xfade_0c02) => {
                // Pick a supported CodeDirectory and keep its identifier
                // and cdhash together. Types 2 and 3 both use SHA-256.
                if matches!(blob.get(37), Some(2 | 3)) {
                    let name = blob.get(u32be(blob, 20)? as usize..)?;
                    let name = std::ffi::CStr::from_bytes_until_nul(name)
                        .ok()?
                        .to_str()
                        .ok()?;
                    id.identifier = name.to_owned();
                    id.cdhash = Some(crate::ui::sha256(blob)[..20].try_into().ok()?);
                }
            }
            (5, 0xfade_7171) => id.entitlements = blob.get(8..)?.to_vec(),
            _ => {}
        }
    }
    Some(())
}

fn image_identity(file: &[u8]) -> Option<Identity> {
    let image = slice(file)?;
    let count = u32le(image, 16)?;
    let mut cmds = image.get(32..)?.get(..u32le(image, 20)? as usize)?;
    let mut id = Identity::default();
    let mut entitlements = None;
    for _ in 0..count {
        let size = u32le(cmds, 4)? as usize;
        if size < 8 {
            return None;
        }
        let (cmd, rest) = cmds.split_at_checked(size)?;
        match u32le(cmd, 0)? {
            0x19 if entitlements.is_none() => entitlements = text_entitlements(cmd, image),
            0x1d => {
                let off = u32le(cmd, 8)? as usize;
                let len = u32le(cmd, 12)? as usize;
                signature(&mut id, image.get(off..off.checked_add(len)?)?)?;
            }
            _ => {}
        }
        cmds = rest;
    }
    if let Some(xml) = entitlements {
        id.entitlements = xml.to_vec();
    }
    Some(id)
}

pub fn parse(file: &[u8]) -> Identity {
    image_identity(file).unwrap_or_default()
}

/// This process's own identity (its main executable).
pub fn own() -> &'static Identity {
    static OWN: OnceLock<Identity> = OnceLock::new();
    OWN.get_or_init(|| {
        let exe = super::CONFIG
            .get()
            .map(|c| c.exe.clone())
            .unwrap_or_default();
        std::fs::read(&exe).map(|b| parse(&b)).unwrap_or_default()
    })
}

/// csops CS_OPS_IDENTITY: a blob of an 8-byte header (0, big-endian length)
/// and the NUL-terminated identifier, as XNU builds it.
pub fn identity_blob(identifier: &str) -> Vec<u8> {
    let mut b = vec![0u8; 4];
    b.extend_from_slice(&((8 + identifier.len() + 1) as u32).to_be_bytes());
    b.extend_from_slice(identifier.as_bytes());
    b.push(0);
    b
}

#[cfg(test)]
mod tests {
    #[test]
    fn identity_blob_layout() {
        let b = super::identity_blob("dev.x");
        assert_eq!(&b[..8], &[0, 0, 0, 0, 0, 0, 0, 14]);
        assert_eq!(&b[8..], b"dev.x\0");
    }
}
