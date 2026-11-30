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
    pub cdhash: [u8; 20],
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

/// Parse a Mach-O image's signing identifier and entitlements.
pub fn parse(file: &[u8]) -> Identity {
    let mut id = Identity::default();
    let Some(b) = slice(file) else { return id };
    let ncmds = u32le(b, 16).unwrap_or(0) as usize;
    let mut o = 32;
    let mut sig_ents: Vec<u8> = Vec::new();
    for _ in 0..ncmds.min(4096) {
        let (Some(cmd), Some(sz)) = (u32le(b, o), u32le(b, o + 4)) else {
            break;
        };
        let sz = sz as usize;
        if sz < 8 {
            break;
        }
        match cmd {
            0x19 => {
                // LC_SEGMENT_64: __TEXT,__entitlements
                let nsect = u32le(b, o + 64).unwrap_or(0) as usize;
                for k in 0..nsect.min(256) {
                    let s = o + 72 + k * 80;
                    let Some(name) = b.get(s..s + 16) else { break };
                    if name.starts_with(b"__entitlements\0") || name == b"__entitlements\0\0" {
                        let size = u64::from_le_bytes(
                            b.get(s + 40..s + 48)
                                .and_then(|x| x.try_into().ok())
                                .unwrap_or([0; 8]),
                        ) as usize;
                        let off = u32le(b, s + 48).unwrap_or(0) as usize;
                        if let Some(x) = b.get(off..off.saturating_add(size)) {
                            id.entitlements = x.to_vec();
                        }
                    }
                }
            }
            0x1d => {
                // LC_CODE_SIGNATURE: the SuperBlob's CodeDirectory and entitlements
                let (Some(off), Some(size)) = (u32le(b, o + 8), u32le(b, o + 12)) else {
                    break;
                };
                if let Some(sb) = b.get(off as usize..(off as usize).saturating_add(size as usize))
                {
                    let count = u32be(sb, 8).unwrap_or(0) as usize;
                    for k in 0..count.min(64) {
                        let (Some(ty), Some(bo)) = (u32be(sb, 12 + k * 8), u32be(sb, 16 + k * 8))
                        else {
                            break;
                        };
                        let bo = bo as usize;
                        match (ty, u32be(sb, bo)) {
                            (0 | 0x1000..=0x1004, Some(0xfade_0c02)) => {
                                // a CodeDirectory (primary or alternate): the
                                // SHA-256 one (hashType 2) gives the cdhash
                                let len = u32be(sb, bo + 4).unwrap_or(0) as usize;
                                if sb.get(bo + 37) == Some(&2) {
                                    if let Some(cd) = sb.get(bo..bo + len) {
                                        let h = crate::ui::sha256(cd);
                                        id.cdhash.copy_from_slice(&h[..20]);
                                    }
                                }
                                if !id.identifier.is_empty() {
                                    continue;
                                }
                                // CodeDirectory: identOffset at +20
                                if let Some(io) = u32be(sb, bo + 20) {
                                    let start = bo + io as usize;
                                    if let Some(rest) = sb.get(start..) {
                                        let end = rest.iter().position(|&c| c == 0).unwrap_or(0);
                                        id.identifier =
                                            String::from_utf8_lossy(&rest[..end]).into_owned();
                                    }
                                }
                            }
                            (5, Some(0xfade_7171)) => {
                                let len = u32be(sb, bo + 4).unwrap_or(8) as usize;
                                if let Some(x) = sb.get(bo + 8..bo + len.max(8)) {
                                    sig_ents = x.to_vec();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        o += sz;
    }
    if id.entitlements.is_empty() {
        id.entitlements = sig_ents;
    }
    id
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

/// The identity of process `pid`, as this process can know it: its own, or
/// that of a client connected over the Mach bridge (daemons.rs).
pub fn of_pid(pid: u32) -> Option<Identity> {
    if pid == 0 || pid == unsafe { super::sys::getpid() } as u32 {
        return Some(own().clone());
    }
    super::daemons::peer(pid).map(|p| p.identity)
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
