//! Ad-hoc code signing, as `codesign --force --sign - --generate-entitlement-der`
//! does it for a simulator build ("Sign to Run Locally"): an embedded
//! signature superblob (CodeDirectory with SHA-256 page hashes, empty
//! requirements, XML and DER entitlements, empty CMS wrapper) in each Mach-O,
//! and `_CodeSignature/CodeResources` sealing every bundle file with SHA-256
//! (`files2`), nested code (frameworks, extensions, dylibs) signed first and
//! then sealed file by file as codesign does for iOS bundles. No SHA-1: the
//! version 1 seal codesign also writes is left empty; see `code_resources`.
//! Also the DER entitlements encoder used for the simulator's
//! `__TEXT,__entitlements` / `__ents_der` sections.
use crate::fsutil;
use crate::plistw::Plist;
use crate::sha::{Sha256, sha256};
use sabled::error::ApiError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const LC_SEGMENT_64: u32 = 0x19;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const MH_MAGIC_64: u32 = 0xfeedfacf;
const MH_EXECUTE: u32 = 2;
/// codesign hashes 16 KiB pages for arm64.
const PAGE: usize = 16384;

const CSMAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade0cc0;
const CSMAGIC_CODEDIRECTORY: u32 = 0xfade0c02;
const CSMAGIC_REQUIREMENTS: u32 = 0xfade0c01;
const CSMAGIC_EMBEDDED_ENTITLEMENTS: u32 = 0xfade7171;
const CSMAGIC_EMBEDDED_DER_ENTITLEMENTS: u32 = 0xfade7172;
const CSMAGIC_BLOBWRAPPER: u32 = 0xfade0b01;

fn bad(path: &Path, why: &str) -> ApiError {
    ApiError::new(
        422,
        "build_failed",
        format!("signing {}: {why}", path.display()),
    )
}

fn u32le(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn u64le(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}
fn put32le(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64le(d: &mut [u8], o: usize, v: u64) {
    d[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

struct Layout {
    ncmds: u32,
    sizeofcmds: u32,
    filetype: u32,
    linkedit_cmd: usize,
    text: (u64, u64),
    sig_cmd: Option<usize>,
    first_section_offset: usize,
}

fn layout(d: &[u8], path: &Path) -> Result<Layout, ApiError> {
    if d.len() < 32 || u32le(d, 0) != MH_MAGIC_64 {
        return Err(bad(
            path,
            "not a thin 64-bit Mach-O (fat binaries are not signed by sable build)",
        ));
    }
    let ncmds = u32le(d, 16);
    let sizeofcmds = u32le(d, 20);
    let mut off = 32;
    let mut linkedit = None;
    let mut text = (0, 0);
    let mut sig = None;
    let mut first_section = usize::MAX;
    for _ in 0..ncmds {
        let cmd = u32le(d, off);
        let size = u32le(d, off + 4) as usize;
        if cmd == LC_SEGMENT_64 {
            let name = std::str::from_utf8(&d[off + 8..off + 24])
                .unwrap_or("")
                .trim_end_matches('\0');
            if name == "__LINKEDIT" {
                linkedit = Some(off);
            }
            if name == "__TEXT" {
                text = (u64le(d, off + 40), u64le(d, off + 48));
            }
            let nsects = u32le(d, off + 64) as usize;
            for s in 0..nsects {
                let so = off + 72 + s * 80;
                let offset = u32le(d, so + 48) as usize;
                let sflags = u32le(d, so + 64);
                // zerofill sections have no file offset
                if offset != 0 && sflags & 0xff != 1 && sflags & 0xff != 0xc {
                    first_section = first_section.min(offset);
                }
            }
        } else if cmd == LC_CODE_SIGNATURE {
            sig = Some(off);
        }
        off += size;
    }
    Ok(Layout {
        ncmds,
        sizeofcmds,
        filetype: u32le(d, 12),
        linkedit_cmd: linkedit.ok_or_else(|| bad(path, "no __LINKEDIT segment"))?,
        text,
        sig_cmd: sig,
        first_section_offset: first_section,
    })
}

pub struct Entitlements {
    pub xml: Vec<u8>,
    pub der: Vec<u8>,
}

impl Entitlements {
    pub fn from_plist(p: &Plist) -> Entitlements {
        Entitlements {
            xml: p.to_xml().into_bytes(),
            der: der_entitlements(p),
        }
    }
}

fn blob(magic: u32, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(8 + payload.len());
    b.extend_from_slice(&magic.to_be_bytes());
    b.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    b.extend_from_slice(payload);
    b
}

/// Sign one Mach-O in place. Returns the cdhash (first 20 bytes of the
/// CodeDirectory's SHA-256).
pub fn sign_macho(
    path: &Path,
    identifier: &str,
    info_plist: Option<&[u8]>,
    code_resources: Option<&[u8]>,
    entitlements: Option<&Entitlements>,
) -> Result<[u8; 20], ApiError> {
    let mut d = fsutil::read(path)?;
    let l = layout(&d, path)?;
    // Drop any existing signature (lld signs arm64 output ad hoc at link time).
    let sig_cmd = match l.sig_cmd {
        Some(off) => {
            let dataoff = u32le(&d, off + 8) as usize;
            d.truncate(dataoff);
            off
        }
        None => {
            let end = 32 + l.sizeofcmds as usize;
            if end + 16 > l.first_section_offset {
                return Err(bad(
                    path,
                    "no room for LC_CODE_SIGNATURE (relink with -headerpad)",
                ));
            }
            d[end..end + 16].fill(0);
            put32le(&mut d, end, LC_CODE_SIGNATURE);
            put32le(&mut d, end + 4, 16);
            put32le(&mut d, 16, l.ncmds + 1);
            put32le(&mut d, 20, l.sizeofcmds + 16);
            end
        }
    };
    // Signature starts 16-byte aligned at the end of __LINKEDIT's data.
    while d.len() % 16 != 0 {
        d.push(0);
    }
    let code_limit = d.len();
    let n_pages = code_limit.div_ceil(PAGE);

    let requirements = blob(CSMAGIC_REQUIREMENTS, &0u32.to_be_bytes());
    let ent_blob = entitlements.map(|e| blob(CSMAGIC_EMBEDDED_ENTITLEMENTS, &e.xml));
    let der_blob = entitlements.map(|e| blob(CSMAGIC_EMBEDDED_DER_ENTITLEMENTS, &e.der));
    let cms = blob(CSMAGIC_BLOBWRAPPER, &[]);

    let n_special: u32 = if der_blob.is_some() {
        7
    } else if ent_blob.is_some() {
        5
    } else if code_resources.is_some() {
        3
    } else {
        2
    };
    let ident = format!("{identifier}\0");
    let header_len = 88usize; // CodeDirectory v0x20400 fixed part
    let ident_off = header_len;
    let hash_off = ident_off + ident.len() + 32 * n_special as usize;
    let cd_len = hash_off + 32 * n_pages;

    // Final signature size, so the load commands can be fixed before hashing.
    let mut blobs_len = cd_len + requirements.len() + cms.len();
    let mut count = 3;
    if let Some(b) = &ent_blob {
        blobs_len += b.len();
        count += 1;
    }
    if let Some(b) = &der_blob {
        blobs_len += b.len();
        count += 1;
    }
    let sig_len = 12 + 8 * count + blobs_len;
    let sig_alloc = (sig_len + 15) & !15;
    put32le(&mut d, sig_cmd + 8, code_limit as u32);
    put32le(&mut d, sig_cmd + 12, sig_alloc as u32);
    let le = l.linkedit_cmd;
    let le_fileoff = u64le(&d, le + 40);
    let new_filesize = (code_limit + sig_alloc) as u64 - le_fileoff;
    put64le(&mut d, le + 32, new_filesize.div_ceil(0x4000) * 0x4000); // vmsize
    put64le(&mut d, le + 48, new_filesize); // filesize

    let mut cd = Vec::with_capacity(cd_len);
    cd.extend_from_slice(&CSMAGIC_CODEDIRECTORY.to_be_bytes());
    cd.extend_from_slice(&(cd_len as u32).to_be_bytes());
    cd.extend_from_slice(&0x20400u32.to_be_bytes()); // version
    cd.extend_from_slice(&0x2u32.to_be_bytes()); // flags: adhoc
    cd.extend_from_slice(&(hash_off as u32).to_be_bytes());
    cd.extend_from_slice(&(ident_off as u32).to_be_bytes());
    cd.extend_from_slice(&n_special.to_be_bytes());
    cd.extend_from_slice(&(n_pages as u32).to_be_bytes());
    cd.extend_from_slice(&(code_limit as u32).to_be_bytes());
    cd.push(32); // hashSize
    cd.push(2); // hashType: SHA-256
    cd.push(0); // platform
    cd.push(14); // pageSize: 16384
    cd.extend_from_slice(&0u32.to_be_bytes()); // spare2
    cd.extend_from_slice(&0u32.to_be_bytes()); // scatterOffset
    cd.extend_from_slice(&0u32.to_be_bytes()); // teamOffset
    cd.extend_from_slice(&0u32.to_be_bytes()); // spare3
    cd.extend_from_slice(&0u64.to_be_bytes()); // codeLimit64
    cd.extend_from_slice(&l.text.0.to_be_bytes()); // execSegBase
    cd.extend_from_slice(&l.text.1.to_be_bytes()); // execSegLimit
    let exec_flags: u64 = if l.filetype == MH_EXECUTE { 1 } else { 0 };
    cd.extend_from_slice(&exec_flags.to_be_bytes());
    debug_assert_eq!(cd.len(), header_len);
    cd.extend_from_slice(ident.as_bytes());
    // Special slots, highest first: -7 DER ents, -6, -5 ents, -4, -3 resources, -2 requirements, -1 Info.plist
    let mut special: BTreeMap<u32, [u8; 32]> = BTreeMap::new();
    if let Some(i) = info_plist {
        special.insert(1, sha256(i));
    }
    special.insert(2, sha256(&requirements));
    if let Some(r) = code_resources {
        special.insert(3, sha256(r));
    }
    if let Some(b) = &ent_blob {
        special.insert(5, sha256(b));
    }
    if let Some(b) = &der_blob {
        special.insert(7, sha256(b));
    }
    for slot in (1..=n_special).rev() {
        cd.extend_from_slice(special.get(&slot).unwrap_or(&[0u8; 32]));
    }
    for p in 0..n_pages {
        let end = ((p + 1) * PAGE).min(code_limit);
        let mut h = Sha256::new();
        h.update(&d[p * PAGE..end]);
        cd.extend_from_slice(&h.finish());
    }
    debug_assert_eq!(cd.len(), cd_len);

    let mut entries: Vec<(u32, &[u8])> = vec![(0, &cd), (2, &requirements)];
    if let Some(b) = &ent_blob {
        entries.push((5, b));
    }
    if let Some(b) = &der_blob {
        entries.push((7, b));
    }
    entries.push((0x10000, &cms));
    let mut sig = Vec::with_capacity(sig_alloc);
    sig.extend_from_slice(&CSMAGIC_EMBEDDED_SIGNATURE.to_be_bytes());
    sig.extend_from_slice(&(sig_len as u32).to_be_bytes());
    sig.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    let mut off = 12 + 8 * entries.len();
    for (t, b) in &entries {
        sig.extend_from_slice(&t.to_be_bytes());
        sig.extend_from_slice(&(off as u32).to_be_bytes());
        off += b.len();
    }
    for (_, b) in &entries {
        sig.extend_from_slice(b);
    }
    sig.resize(sig_alloc, 0);
    d.extend_from_slice(&sig);
    let tmp = path.with_extension("sabletmp");
    fsutil::write(&tmp, &d)?;
    let perms = std::fs::metadata(path).map(|m| m.permissions()).ok();
    std::fs::rename(&tmp, path).map_err(fsutil::io(path))?;
    if let Some(p) = perms {
        let _ = std::fs::set_permissions(path, p);
    }
    let full = sha256(&cd);
    let mut cdhash = [0u8; 20];
    cdhash.copy_from_slice(&full[..20]);
    Ok(cdhash)
}

fn weight(w: i64) -> Plist {
    Plist::dict().set("weight", Plist::Real(w as f64))
}

/// codesign's version 1 `rules`, kept (with an empty `files`) for Security's format check.
fn rules() -> Plist {
    let w = weight;
    Plist::dict()
        .set("^.*", true)
        .set("^.*\\.lproj/", w(1000).set("optional", true))
        .set("^.*\\.lproj/locversion.plist$", w(1100).set("omit", true))
        .set("^Base\\.lproj/", w(1010))
        .set("^version.plist$", true)
}

/// codesign's `rules2`, which `files2` follows.
fn rules2() -> Plist {
    let w = weight;
    Plist::dict()
        .set(".*\\.dSYM($|/)", w(11))
        .set("^(.*/)?\\.DS_Store$", w(2000).set("omit", true))
        .set("^.*", true)
        .set("^.*\\.lproj/", w(1000).set("optional", true))
        .set("^.*\\.lproj/locversion.plist$", w(1100).set("omit", true))
        .set("^Base\\.lproj/", w(1010))
        .set("^Info\\.plist$", w(20).set("omit", true))
        .set("^PkgInfo$", w(20).set("omit", true))
        .set("^embedded\\.provisionprofile$", w(20))
        .set("^version\\.plist$", w(20))
}

/// Nested code inside a bundle that must be signed before the bundle.
fn nested_code(bundle: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in ["Frameworks", "PlugIns", "Extensions", "AppClips", "Watch"] {
        let Ok(entries) = std::fs::read_dir(bundle.join(dir)) else {
            continue;
        };
        let mut v: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        v.sort();
        for p in v {
            match fsutil::ext(&p).as_str() {
                "framework" | "appex" | "app" | "dylib" | "xpc" => out.push(p),
                _ => {}
            }
        }
    }
    out
}

fn is_lproj(rel: &str) -> bool {
    rel.split('/').any(|c| c.ends_with(".lproj"))
}

/// Sign a bundle (.app, .appex, .framework) or a bare dylib, inner code first.
/// `entitlements` applies to the bundle's own executable only.
pub fn sign_bundle(bundle: &Path, entitlements: Option<&Plist>) -> Result<[u8; 20], ApiError> {
    if bundle.is_file() {
        let id = fsutil::stem(bundle);
        return sign_macho(bundle, &id, None, None, None);
    }
    for n in nested_code(bundle) {
        sign_bundle(&n, None)?;
    }
    let info_path = bundle.join("Info.plist");
    let info_bytes = std::fs::read(&info_path).ok();
    let info = info_bytes.as_deref().and_then(|b| Plist::parse(b).ok());
    let exe_name = info
        .as_ref()
        .and_then(|i| i.str("CFBundleExecutable").map(str::to_string))
        .unwrap_or_else(|| fsutil::stem(bundle));
    let ident = info
        .as_ref()
        .and_then(|i| i.str("CFBundleIdentifier").map(str::to_string))
        .unwrap_or_else(|| exe_name.clone());
    let exe = bundle.join(&exe_name);

    let cr = code_resources(bundle, &exe_name)?;
    let cr_bytes = cr.to_xml().into_bytes();
    fsutil::write(&bundle.join("_CodeSignature/CodeResources"), &cr_bytes)?;
    if !exe.is_file() {
        return Err(bad(
            bundle,
            &format!("bundle executable {exe_name} is missing"),
        ));
    }
    let ents = entitlements.map(Entitlements::from_plist);
    sign_macho(
        &exe,
        &ident,
        info_bytes.as_deref(),
        Some(&cr_bytes),
        ents.as_ref(),
    )
}

/// `_CodeSignature/CodeResources`: every file but the bundle's executable,
/// Info.plist (bound by the CodeDirectory's special slot), PkgInfo and the
/// signature directory, by SHA-256 in `files2` under codesign's `rules2`.
/// Nested code is already signed and is sealed file by file, its executable
/// and `_CodeSignature/CodeResources` included: codesign's iOS rules have no
/// `nested` rule, so `codesign --verify --strict` reports a cdhash entry for
/// `PlugIns/X.appex` as a missing file and its contents as added files.
///
/// codesign also writes a version 1 seal (`files`, SHA-1, for systems before
/// OS X 10.9). Security reads `files2` whenever it is present, but its format
/// check needs `rules` and `files` dictionaries: without them `codesign
/// --verify` fails with "code has no resources but signature indicates they
/// must be present" (Xcode 27.2, macOS 26.7). So both are written, `rules` as
/// codesign writes it and `files` empty. With that, Apple's `codesign --verify
/// --deep --strict` accepts the bundle, the Simulator (iOS 27.2) installs and
/// launches it, and so does Sable's real runtime (checked on EC2 with
/// SimpleLogin, which has two app extensions).
fn code_resources(bundle: &Path, exe_name: &str) -> Result<Plist, ApiError> {
    let mut files2 = Plist::dict();
    for f in walk_all(bundle) {
        let rel = f
            .strip_prefix(bundle)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if rel == exe_name
            || rel == "Info.plist"
            || rel == "PkgInfo"
            || rel.starts_with("_CodeSignature/")
            || rel.ends_with(".DS_Store")
        {
            continue;
        }
        let meta = std::fs::symlink_metadata(&f).map_err(fsutil::io(&f))?;
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&f).map_err(fsutil::io(&f))?;
            files2.insert(
                &rel,
                Plist::dict().set("symlink", target.to_string_lossy().into_owned()),
            );
            continue;
        }
        let data = fsutil::read(&f)?;
        let mut e = Plist::dict().set("hash2", Plist::Data(sha256(&data).to_vec()));
        if is_lproj(&rel) {
            e.insert("optional", true.into());
        }
        files2.insert(&rel, e);
    }
    Ok(Plist::dict()
        .set("files", Plist::dict())
        .set("files2", files2)
        .set("rules", rules())
        .set("rules2", rules2()))
}

fn walk_all(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => stack.push(p),
                Ok(_) => out.push(p),
                Err(_) => {}
            }
        }
    }
    out.sort();
    out
}

// ------------------------------------------------------------- DER entitlements

fn der_len(n: usize, out: &mut Vec<u8>) {
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n
            .to_be_bytes()
            .iter()
            .copied()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    der_len(content.len(), &mut v);
    v.extend_from_slice(content);
    v
}

fn der_value(p: &Plist) -> Vec<u8> {
    match p {
        Plist::Bool(b) => der(0x01, &[if *b { 0xff } else { 0 }]),
        Plist::Int(i) => {
            let mut bytes: Vec<u8> = i.to_be_bytes().to_vec();
            while bytes.len() > 1
                && ((bytes[0] == 0 && bytes[1] & 0x80 == 0)
                    || (bytes[0] == 0xff && bytes[1] & 0x80 != 0))
            {
                bytes.remove(0);
            }
            der(0x02, &bytes)
        }
        Plist::Real(r) => der(0x0c, r.to_string().as_bytes()),
        Plist::Str(s) => der(0x0c, s.as_bytes()),
        Plist::Data(d) => der(0x04, d),
        Plist::Arr(a) => der(0x30, &a.iter().flat_map(der_value).collect::<Vec<u8>>()),
        Plist::Dict(m) => {
            let mut content = Vec::new();
            for (k, v) in m {
                let mut pair = der(0x0c, k.as_bytes());
                pair.extend(der_value(v));
                content.extend(der(0x30, &pair));
            }
            der(0xb0, &content)
        }
    }
}

/// The DER form `codesign --generate-entitlement-der` embeds:
/// [APPLICATION 16] { INTEGER 1, [CONTEXT 16] { SEQUENCE { key, value } ... } }.
pub fn der_entitlements(p: &Plist) -> Vec<u8> {
    let mut content = der(0x02, &[1]);
    content.extend(der_value(p));
    der(0x70, &content)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn der_matches_codesign() {
        let p = Plist::dict().set(
            "application-identifier",
            "FAKETEAMID.dev.sable.corpus.UIKitTemplate",
        );
        let d = der_entitlements(&p);
        let expected_head = [
            0x70, 0x4a, 0x02, 0x01, 0x01, 0xb0, 0x45, 0x30, 0x43, 0x0c, 0x16,
        ];
        assert_eq!(&d[..11], &expected_head);
        assert_eq!(d.len(), 0x4c);
    }

    /// CodeResources seals with SHA-256 only (files2), nested code file by
    /// file as codesign does for iOS; the version 1 `files` is present but
    /// empty (no SHA-1), next to codesign's `rules`.
    #[test]
    fn code_resources_is_sha256_only() {
        let b = std::env::temp_dir().join(format!("sable-sign-cr-{}/A.app", std::process::id()));
        let _ = std::fs::remove_dir_all(b.parent().unwrap());
        for (rel, data) in [
            ("A", &b"exe"[..]),
            ("Info.plist", b"<plist/>"),
            ("PkgInfo", b"APPL????"),
            ("asset.car", b"car"),
            ("en.lproj/Main.strings", b"s"),
            ("_CodeSignature/CodeResources", b"old"),
            ("PlugIns/E.appex/E", b"e"),
            ("PlugIns/E.appex/Info.plist", b"i"),
            ("PlugIns/E.appex/_CodeSignature/CodeResources", b"cr"),
        ] {
            fsutil::write(&b.join(rel), data).unwrap();
        }
        let cr = code_resources(&b, "A").unwrap();
        let _ = std::fs::remove_dir_all(b.parent().unwrap());

        assert!(matches!(cr.get("files"), Some(Plist::Dict(d)) if d.is_empty()));
        assert!(matches!(cr.get("rules"), Some(Plist::Dict(d)) if d.contains_key("^.*")));
        assert!(cr.get("rules2").is_some());
        let Some(Plist::Dict(files2)) = cr.get("files2") else {
            panic!("no files2")
        };
        let keys: Vec<&str> = files2.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "PlugIns/E.appex/E",
                "PlugIns/E.appex/Info.plist",
                "PlugIns/E.appex/_CodeSignature/CodeResources",
                "asset.car",
                "en.lproj/Main.strings",
            ]
        );
        for (k, v) in files2 {
            let Some(Plist::Data(h)) = v.get("hash2") else {
                panic!("{k} has no hash2")
            };
            assert_eq!(h.len(), 32, "{k}");
        }
        let car = files2["asset.car"].get("hash2");
        assert!(matches!(car, Some(Plist::Data(h)) if *h == sha256(b"car").to_vec()));
        assert!(matches!(
            files2["en.lproj/Main.strings"].get("optional"),
            Some(Plist::Bool(true))
        ));
        let xml = cr.to_xml();
        assert!(!xml.contains("<key>hash</key>") && !xml.contains("cdhash"));
    }
}
