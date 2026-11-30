//! The host libraries of a simulator process.
//!
//! On a Mac, dyld_sim loads `libsystem_kernel`, `libsystem_platform` and
//! `libsystem_pthread` from the host's /usr/lib/system rather than from the
//! simulator runtime. Sable ships its own (modules/sable/libsystem, original
//! code built by scripts/build-libsystem.sh), embedded in this binary, so a
//! Linux host needs no macOS files: paths to them are redirected to copies
//! of the embedded images.
//!
//! `SABLE_SIM_HOST_LIBS=DIR` redirects to the files in DIR instead, for
//! example the Mac's own copies to compare behaviour. See docs/libsystem.md.

use super::sys;
use std::sync::OnceLock;

/// The image each dyld_sim path names (the `_debug` variants are what
/// `DYLD_IMAGE_SUFFIX=_debug` asks for; Sable has one build).
const LIBS: [(&str, usize); 5] = [
    ("libsystem_kernel.dylib", 0),
    ("libsystem_platform.dylib", 1),
    ("libsystem_pthread.dylib", 2),
    ("libsystem_platform_debug.dylib", 1),
    ("libsystem_pthread_debug.dylib", 2),
];

static IMAGES: [(&str, &[u8]); 3] = [
    (
        "libsystem_kernel.dylib",
        include_bytes!("../../libsystem/bin/libsystem_kernel.dylib"),
    ),
    (
        "libsystem_platform.dylib",
        include_bytes!("../../libsystem/bin/libsystem_platform.dylib"),
    ),
    (
        "libsystem_pthread.dylib",
        include_bytes!("../../libsystem/bin/libsystem_pthread.dylib"),
    ),
];

/// Where to open the library dyld_sim asked for at `path`, if it is a host
/// library. None leaves the path alone.
pub fn redirect(path: &str) -> Option<String> {
    let name = path.strip_prefix("/usr/lib/system/")?;
    if let Some(dir) = std::env::var_os("SABLE_SIM_HOST_LIBS").filter(|d| !d.is_empty()) {
        let file = name.rsplit('/').next()?;
        let known = LIBS.iter().any(|(n, _)| *n == file) || name == "host/liblaunch_sim.dylib";
        return known.then(|| format!("{}/{file}", dir.to_string_lossy()));
    }
    let &(_, i) = LIBS.iter().find(|(n, _)| *n == name)?;
    embedded().get(i).cloned()
}

/// Create the embedded images now (before the sandbox, which refuses
/// memfd_create), unless SABLE_SIM_HOST_LIBS names files instead.
pub fn prepare() {
    if std::env::var_os("SABLE_SIM_HOST_LIBS").is_none_or(|d| d.is_empty()) {
        let _ = embedded();
    }
}

/// Paths of the embedded images, created on first use.
fn embedded() -> &'static Vec<String> {
    static PATHS: OnceLock<Vec<String>> = OnceLock::new();
    PATHS.get_or_init(|| {
        IMAGES
            .iter()
            .map(|(name, bytes)| {
                memfd(name, bytes)
                    .or_else(|| temp_file(name, bytes))
                    .unwrap_or_else(|| {
                        super::log(&format!("cannot provide {name}"));
                        String::new()
                    })
            })
            .collect()
    })
}

const MFD_CLOEXEC: u64 = 1;
const MFD_ALLOW_SEALING: u64 = 2;
const MFD_EXEC: u64 = 0x10;
const F_ADD_SEALS: u64 = 1033;
const F_DUPFD_CLOEXEC: u64 = 1030;
const SEALS: u64 = 0x1 | 0x2 | 0x4 | 0x8; // SEAL, SHRINK, GROW, WRITE

/// An executable, sealed memfd holding the image, named by /proc/self/fd.
fn memfd(name: &str, bytes: &[u8]) -> Option<String> {
    let cname = format!("sable-{name}\0");
    let create = |flags: u64| {
        sys::call(
            sys::nr::MEMFD_CREATE,
            [cname.as_ptr() as u64, flags, 0, 0, 0, 0],
        )
    };
    let fd = create(MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_EXEC)
        .or_else(|_| create(MFD_CLOEXEC | MFD_ALLOW_SEALING))
        .ok()?;
    let ok = write_all(fd, bytes) && {
        let _ = sys::call(sys::nr::FCNTL, [fd, F_ADD_SEALS, SEALS, 0, 0, 0]);
        // hosts with vm.memfd_noexec=2 refuse executable mappings of memfds
        let p = unsafe {
            sys::mmap(
                std::ptr::null_mut(),
                4096,
                sys::PROT_READ | sys::PROT_EXEC,
                sys::MAP_PRIVATE,
                fd as i32,
                0,
            )
        };
        let mapped = p != sys::MAP_FAILED;
        if mapped {
            unsafe { sys::munmap(p, 4096) };
        }
        mapped
    };
    // keep it out of the guest's way: guests get the lowest free descriptors
    let high = sys::call(sys::nr::FCNTL, [fd, F_DUPFD_CLOEXEC, 900, 0, 0, 0]);
    let _ = sys::call(sys::nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
    let fd = high.ok().filter(|_| ok)?;
    Some(format!("/proc/self/fd/{fd}"))
}

/// Fallback: a private file in $TMPDIR named by the image's contents.
fn temp_file(name: &str, bytes: &[u8]) -> Option<String> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
    }
    let base = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
    let uid = sys::call(sys::nr::GETUID, [0; 6]).unwrap_or(0);
    let dir = format!("{base}/sable-libsystem-{uid}-{h:016x}");
    let path = format!("{dir}/{name}");
    if std::fs::read(&path).is_ok_and(|b| b == bytes) {
        return Some(path);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let tmp = format!("{path}.{}", unsafe { sys::getpid() });
    std::fs::write(&tmp, bytes).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    Some(path)
}

fn write_all(fd: u64, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        match sys::call(
            sys::nr::WRITE,
            [fd, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0, 0],
        ) {
            Ok(n) if n > 0 => bytes = &bytes[n as usize..],
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_images_are_arm64_dylibs_with_host_install_names() {
        for (name, bytes) in super::IMAGES {
            assert_eq!(
                &bytes[..4],
                &[0xcf, 0xfa, 0xed, 0xfe],
                "{name}: 64-bit Mach-O"
            );
            assert_eq!(
                u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                0x0100_000c,
                "{name}: arm64"
            );
            assert_eq!(
                u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                6,
                "{name}: MH_DYLIB"
            );
            let id = format!("/usr/lib/system/{name}");
            assert!(
                bytes.windows(id.len()).any(|w| w == id.as_bytes()),
                "{name}: install name"
            );
        }
    }
}
