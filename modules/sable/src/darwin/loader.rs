//! What the XNU kernel and the macOS host dyld do before dyld_sim runs: map the
//! main executable and dyld_sim, build the initial stack (KernelArgs layout),
//! and call `_dyld_sim_prepare` with the host's SyscallHelpers table.

use super::{commpage, helpers, mem, sys, thread, trap};
use std::ffi::c_void;
use std::os::unix::io::AsRawFd;

pub struct Segment {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
    pub filesize: u64,
    pub prot: i32,
}

pub struct MachO {
    pub filetype: u32,
    pub segments: Vec<Segment>,
    pub unixthread_pc: Option<u64>,
    pub entryoff: Option<u64>,
    pub platform: Option<u32>,
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub fn parse(b: &[u8]) -> Result<MachO, String> {
    if b.len() < 32 || u32le(b, 0) != 0xfeed_facf {
        return Err("not a 64-bit Mach-O (fat files: extract the arm64 slice)".into());
    }
    if u32le(b, 4) != 0x0100_000c {
        return Err("not arm64".into());
    }
    let filetype = u32le(b, 12);
    let ncmds = u32le(b, 16);
    let mut o = 32;
    let mut m = MachO {
        filetype,
        segments: vec![],
        unixthread_pc: None,
        entryoff: None,
        platform: None,
    };
    for _ in 0..ncmds {
        let cmd = u32le(b, o);
        let size = u32le(b, o + 4) as usize;
        match cmd {
            0x19 => {
                let name = String::from_utf8_lossy(&b[o + 8..o + 24])
                    .trim_end_matches('\0')
                    .to_string();
                m.segments.push(Segment {
                    name,
                    vmaddr: u64le(b, o + 24),
                    vmsize: u64le(b, o + 32),
                    fileoff: u64le(b, o + 40),
                    filesize: u64le(b, o + 48),
                    prot: u32le(b, o + 60) as i32,
                });
            }
            0x5 => {
                // LC_UNIXTHREAD: flavor, count, then arm_thread_state64 (pc at +256)
                m.unixthread_pc = Some(u64le(b, o + 16 + 256));
            }
            0x8000_0028 => m.entryoff = Some(u64le(b, o + 8)),
            0x32 => m.platform = Some(u32le(b, o + 8)),
            _ => {}
        }
        o += size;
    }
    Ok(m)
}

/// Map a Mach-O's segments at `slide` (skipping __PAGEZERO). Returns the address of the header.
pub fn map_image(path: &str, m: &MachO, slide: u64) -> Result<u64, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let fd = file.as_raw_fd();
    let mut header = 0;
    for s in &m.segments {
        if s.vmsize == 0 || (s.prot == 0 && s.fileoff == 0 && s.filesize == 0) {
            continue;
        }
        let addr = s.vmaddr + slide;
        if s.fileoff == 0 && s.filesize > 0 {
            header = addr;
        }
        if s.filesize > 0 {
            mem::map_file(
                Some(addr),
                s.filesize,
                s.prot | if s.filesize % 0x1000 != 0 { 2 } else { 0 },
                false,
                fd,
                s.fileoff,
            )
            .map_err(|e| format!("map {} of {path}: errno {e}", s.name))?;
            // zero the tail of the last file page
            let end = addr + s.filesize;
            let page_end = mem::round_up(end, 0x1000);
            if page_end > end && s.prot & 2 != 0 {
                unsafe { std::ptr::write_bytes(end as *mut u8, 0, (page_end - end) as usize) };
            }
            if s.filesize % 0x1000 != 0 && s.prot & 2 == 0 {
                unsafe { std::ptr::write_bytes(end as *mut u8, 0, (page_end - end) as usize) };
                mem::protect(addr, s.filesize, s.prot)
                    .map_err(|e| format!("protect {}: {e}", s.name))?;
            }
        }
        let filled = mem::round_up(s.filesize, 0x1000);
        if s.vmsize > filled {
            mem::map_anon(Some(addr + filled), s.vmsize - filled, s.prot, 0, 0)
                .map_err(|e| format!("zero-fill {} of {path}: errno {e}", s.name))?;
        }
    }
    Ok(header)
}

fn span(m: &MachO) -> (u64, u64) {
    let segs = m.segments.iter().filter(|s| s.name != "__PAGEZERO");
    let lo = segs.clone().map(|s| s.vmaddr).min().unwrap_or(0);
    let hi = segs.map(|s| s.vmaddr + s.vmsize).max().unwrap_or(0);
    (lo, hi)
}

/// The runtime's version, from its SystemVersion.plist (an XML plist).
pub struct RuntimeVersion {
    pub version: String,
    pub build: String,
    /// Directory holding `dyld_sim_shared_cache_arm64` (see `shared_cache_dir`).
    pub shared_cache: String,
}

/// Where the runtime's dyld shared cache is. iOS 27 runtimes ship it in the
/// runtime root. Earlier ones (iOS 26 and before) ship none: CoreSimulator
/// builds it on the Mac the first time a device boots, into
/// `/Library/Developer/CoreSimulator/Caches/dyld/<macOS build>/<runtime id>.<build>/`,
/// and that directory has to come with the runtime (`SABLE_SIM_DYLD_CACHE`).
/// Without a cache dyld_sim loads every dylib from disk, which the real
/// Simulator never does, and Foundation recurses into CoreFoundation until
/// the stack runs out, so Sable refuses instead.
fn shared_cache_dir(root: &str, version: &str, build: &str) -> Result<String, String> {
    const CACHE: &str = "dyld_sim_shared_cache_arm64";
    if let Some(dir) = std::env::var_os("SABLE_SIM_DYLD_CACHE") {
        let dir = dir.to_string_lossy().into_owned();
        if std::path::Path::new(&dir).join(CACHE).is_file() {
            return Ok(dir);
        }
        return Err(format!("SABLE_SIM_DYLD_CACHE={dir}: no {CACHE} there"));
    }
    let dir = format!("{root}/System/Library/Caches/com.apple.dyld");
    if std::path::Path::new(&dir).join(CACHE).is_file() {
        return Ok(dir);
    }
    Err(format!(
        "iOS {version} ({build}) has no dyld shared cache in its runtime root. CoreSimulator builds it \
         on the Mac when a device first boots, in /Library/Developer/CoreSimulator/Caches/dyld/<macOS build>/\
         <runtime id>.{build}/; set SABLE_SIM_DYLD_CACHE to that directory"
    ))
}

/// iOS runtime versions (major, minor) in the tested matrix
/// (docs/support-matrix.md, "Runtime versions"). Others are refused unless
/// SABLE_ALLOW_UNTESTED_RUNTIME is set. Behaviour that differs between them
/// is chosen by probes, never by version: the dyld cache's location and its
/// file identities (`shared_cache_dir`, dyldcache.rs), MIG routine numbers
/// and initializers (the agent).
pub const TESTED: &[(u32, u32)] = &[(26, 5), (27, 0), (27, 1), (27, 2)];

pub fn runtime_version(root: &str) -> Result<RuntimeVersion, String> {
    let path = format!("{root}/System/Library/CoreServices/SystemVersion.plist");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("{path}: {e} (is --root an iOS Simulator RuntimeRoot?)"))?;
    let value = |key: &str| -> Option<String> {
        let at = text.find(&format!("<key>{key}</key>"))?;
        let rest = &text[at..];
        let start = rest.find("<string>")? + "<string>".len();
        let end = rest[start..].find("</string>")?;
        Some(rest[start..start + end].trim().to_string())
    };
    let name = value("ProductName").unwrap_or_default();
    let (Some(version), Some(build)) = (value("ProductVersion"), value("ProductBuildVersion"))
    else {
        return Err(format!("{path}: no ProductVersion/ProductBuildVersion"));
    };
    if name != "iPhone OS" && name != "iOS" {
        return Err(format!(
            "{path}: {name} {version} is not an iOS runtime; sable sim runs iOS Simulator runtimes"
        ));
    }
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if !TESTED.contains(&(major, minor))
        && std::env::var_os("SABLE_ALLOW_UNTESTED_RUNTIME").is_none()
    {
        let tested: Vec<String> = TESTED.iter().map(|(a, b)| format!("{a}.{b}")).collect();
        return Err(format!(
            "iOS {version} ({build}) is not a runtime Sable has been tested with (iOS {}); \
             set SABLE_ALLOW_UNTESTED_RUNTIME=1 to try it anyway",
            tested.join(", ")
        ));
    }
    let shared_cache = shared_cache_dir(root, &version, &build)?;
    Ok(RuntimeVersion {
        version,
        build,
        shared_cache,
    })
}

/// Build the process and jump into dyld_sim. Never returns on success.
pub fn launch(root: &str, argv: &[String]) -> Result<std::convert::Infallible, String> {
    let runtime = runtime_version(root)?;
    super::dyldcache::load(&runtime.shared_cache, root)?;
    let exe_path = std::fs::canonicalize(&argv[0]).map_err(|e| format!("{}: {e}", argv[0]))?;
    let exe_path = exe_path.to_string_lossy().into_owned();
    let exe_bytes = std::fs::read(&exe_path).map_err(|e| format!("{exe_path}: {e}"))?;
    let exe = parse(&exe_bytes)?;
    super::prefetch::start(root, &runtime.build, &exe_path);
    if exe.filetype != 2 {
        return Err("not an MH_EXECUTE".into());
    }
    if !matches!(exe.platform, Some(7) | Some(9) | Some(8)) {
        return Err(format!(
            "not an iOS Simulator binary (platform {:?})",
            exe.platform
        ));
    }
    let dyld_path = format!("{root}/usr/lib/dyld_sim");
    let dyld_bytes = std::fs::read(&dyld_path).map_err(|e| format!("{dyld_path}: {e}"))?;
    let dyld = parse(&dyld_bytes)?;
    let entry = dyld.unixthread_pc.ok_or("dyld_sim has no LC_UNIXTHREAD")?;

    // Snapshot the host's executable mappings before any guest image is
    // mapped: only those may make real Linux syscalls (confine/sim.rs).
    trap::install_altstack();
    trap::install_handlers();
    super::prof::arm();
    crate::confine::sim::snapshot();
    #[cfg(target_arch = "aarch64")]
    super::direct::init();
    commpage::map()?;
    // Darwin's __PAGEZERO: keep the low 4 GiB unmapped for the guest.
    unsafe {
        sys::mmap(
            0x10000 as *mut c_void,
            0x1_0000_0000 - 0x10000,
            0,
            sys::MAP_PRIVATE | sys::MAP_ANON | sys::MAP_NORESERVE | sys::MAP_FIXED_NOREPLACE,
            -1,
            0,
        )
    };

    // main executable at its preferred address (dyld_sim rebases it if needed)
    let main_mh = map_image(&exe_path, &exe, 0)?;
    // dyld_sim anywhere in the arena
    let (lo, hi) = span(&dyld);
    let base = mem::SPACE
        .lock()
        .unwrap()
        .reserve(hi - lo, 0x10_0000)
        .ok_or("no space for dyld_sim")?;
    let dyld_slide = base - lo;
    let dyld_mh = map_image(&dyld_path, &dyld, dyld_slide)?;
    crate::trace!(
        "main executable at {main_mh:#x}, dyld_sim at {dyld_mh:#x} (entry {:#x})",
        entry + dyld_slide
    );

    // environment: what CoreSimulator gives a simctl-spawned process
    let host_home =
        std::env::var("SABLE_SIM_HOME").unwrap_or_else(|_| "/tmp/sable-sim-home".into());
    let _ = std::fs::create_dir_all(format!("{host_home}/tmp"));
    global_preferences(&host_home);
    let mut env: Vec<String> = vec![
        format!("DYLD_ROOT_PATH={root}"),
        format!("IPHONE_SIMULATOR_ROOT={root}"),
        format!("SIMULATOR_ROOT={root}"),
        format!("DYLD_SHARED_CACHE_DIR={}", runtime.shared_cache),
        format!("DYLD_FALLBACK_FRAMEWORK_PATH={root}/System/Library/Frameworks"),
        format!("DYLD_FALLBACK_LIBRARY_PATH={root}/usr/lib"),
        format!("PATH={root}/usr/bin:{root}/bin:{root}/usr/sbin:{root}/sbin"),
        format!("HOME={host_home}"),
        format!("CFFIXED_USER_HOME={host_home}"),
        format!("TMPDIR={host_home}/tmp/"),
        format!("IPHONE_SHARED_RESOURCES_DIRECTORY={host_home}"),
        format!("SIMULATOR_SHARED_RESOURCES_DIRECTORY={host_home}"),
        format!("SIMULATOR_RUNTIME_VERSION={}", runtime.version),
        format!("SIMULATOR_RUNTIME_BUILD_VERSION={}", runtime.build),
        // the device: defaults are an iPhone 18 Pro; SIMCTL_CHILD_ overrides
        "SIMULATOR_MODEL_IDENTIFIER=iPhone19,2".into(),
        "SIMULATOR_DEVICE_NAME=Sable".into(),
        "SIMULATOR_UDID=00000000-0000-0000-0000-000000005AB1".into(),
        "SIMULATOR_ARCHS=arm64".into(),
        "SIMULATOR_MAINSCREEN_WIDTH=1206".into(),
        "SIMULATOR_MAINSCREEN_HEIGHT=2622".into(),
        "SIMULATOR_MAINSCREEN_SCALE=3.000000".into(),
        "XPC_FLAGS=0x0".into(),
        // libxpc in a simulator process finds its launchd_sim by this name on the
        // bootstrap port; Sable's bootstrap port answers for both.
        "XPC_SIMULATOR_LAUNCHD_NAME=com.apple.CoreSimulator.SimDevice.00000000-0000-0000-0000-000000005AB1".into(),
        // No cfprefsd runs under Sable: CoreFoundation reads preference plists
        // directly (its own daemon-less mode) from CFFIXED_USER_HOME.
        "__CFPREFERENCES_AVOID_DAEMON=1".into(),
        "XPC_SERVICE_NAME=com.apple.xpc.launchd.oneshot.sable".into(),
        // No logd or diagnosticd runs under Sable, so os_log messages reach no
        // one. Without this libsystem_trace still formats each one for a live
        // stream (and symbolizes its caller): seconds of main-thread CPU when
        // UIKit logs heavily, as its keyboard does once a text field is edited.
        // NSLog keeps writing to stderr. SIMCTL_CHILD_OS_ACTIVITY_MODE overrides.
        "OS_ACTIVITY_MODE=disable".into(),
    ];
    for (k, v) in std::env::vars() {
        if let Some(name) = k.strip_prefix("SIMCTL_CHILD_") {
            env.retain(|e| !e.starts_with(&format!("{name}=")));
            env.push(format!("{name}={v}"));
        }
    }
    // main thread stack: 8 MiB, Darwin-style
    let stack_size = 8 << 20;
    let stack_lo = mem::map_anon(None, stack_size + mem::PAGE, 3, mem::PAGE, 30)
        .map_err(|e| format!("stack: {e}"))?;
    unsafe { sys::mprotect(stack_lo as *mut c_void, mem::PAGE as usize, 0) };
    let stack_hi = stack_lo + mem::PAGE + stack_size;
    super::bsd::MAIN_STACK_TOP.store(stack_hi, std::sync::atomic::Ordering::Relaxed);
    let apple: Vec<String> = vec![
        format!("executable_path={exe_path}"),
        String::new(),
        String::new(),
        String::new(),
        format!("ptr_munge={:#x}", entropy() | 1),
        format!(
            "main_stack={stack_hi:#x},{stack_size:#x},{stack_lo:#x},{:#x}",
            stack_size + mem::PAGE
        ),
        "executable_file=0x0,0x0".into(),
        "dyld_file=0x0,0x0".into(),
        "executable_cdhash=0000000000000000000000000000000000000000".into(),
        "executable_boothash=0000000000000000000000000000000000000000".into(),
        format!("th_port={:#x}", super::mach::thread_port()),
        format!("malloc_entropy={:#x},{:#x}", entropy(), entropy()),
        format!("stack_guard={:#x}", entropy() & !0xff),
    ];

    // strings at the very top
    let mut top = stack_hi - 0x10;
    // `reserve` zero bytes after a string: room a zygote child uses to put
    // its own value there (darwin/zygote.rs, per-launch homes)
    let mut put_str = |s: &str, reserve: usize| -> u64 {
        top -= (s.len() + 1 + reserve) as u64;
        super::wr_bytes(top, s.as_bytes());
        super::wr_bytes(top + s.len() as u64, &[0]);
        top
    };
    let argv_p: Vec<u64> = argv
        .iter()
        .enumerate()
        .map(|(i, a)| put_str(if i == 0 { &exe_path } else { a }, 0))
        .collect();
    let template = super::zygote::serving();
    let reserve = |s: &str| {
        if template
            && super::zygote::PER_LAUNCH_ENV
                .iter()
                .any(|k| s.starts_with(&format!("{k}=")))
        {
            super::zygote::ENV_RESERVE
        } else {
            0
        }
    };
    let env_p: Vec<u64> = env.iter().map(|s| put_str(s, reserve(s))).collect();
    *ENV_STRINGS.lock().unwrap() = env_p
        .iter()
        .zip(&env)
        .map(|(a, s)| (*a, s.len() + reserve(s)))
        .collect();
    let apple_p: Vec<u64> = apple.iter().map(|s| put_str(s, 0)).collect();
    let mut words: Vec<u64> = vec![main_mh, argv_p.len() as u64];
    words.extend(&argv_p);
    words.push(0);
    words.extend(&env_p);
    words.push(0);
    words.extend(&apple_p);
    words.push(0);
    let mut sp = (top - words.len() as u64 * 8) & !0xf;
    // leave room below for start_glue + the 9th argument
    let kargs = sp;
    for (i, w) in words.iter().enumerate() {
        super::wr64(kargs + i as u64 * 8, *w);
    }
    let argv_addr = kargs + 16;
    let envp_addr = argv_addr + (argv_p.len() as u64 + 1) * 8;
    let apple_addr = envp_addr + (env_p.len() as u64 + 1) * 8;
    sp -= 32;
    let glue = sp + 16;
    super::wr64(sp, glue); // 9th argument (startGlue*) on the stack

    let table = helpers::build(stack_lo, stack_hi)?;
    let boot = helpers::bootstrap()?;

    // Main thread: libpthread's __pthread_init takes the main thread's
    // pthread_s to be at TPIDRRO_EL0 - 0xe0 (the TSD is embedded at that
    // offset), so the initial TSD points 0xe0 into zeroed pthread storage.
    let pthread_main =
        mem::map_anon(None, 4 * mem::PAGE, 3, mem::PAGE, 0).map_err(|e| format!("tsd: {e}"))?;
    let tsd = pthread_main + 0xe0;
    thread::init_main(stack_lo, stack_hi);

    let mut regs = trap::GuestRegs::default();
    regs.x[0] = argv_p.len() as u64;
    regs.x[1] = argv_addr;
    regs.x[2] = envp_addr;
    regs.x[3] = apple_addr;
    regs.x[4] = main_mh;
    regs.x[5] = dyld_mh;
    regs.x[6] = dyld_slide;
    regs.x[7] = table;
    regs.x[9] = entry + dyld_slide;
    regs.x[19] = argv_p.len() as u64;
    regs.x[20] = argv_addr;
    regs.x[21] = envp_addr;
    regs.x[22] = apple_addr;
    regs.sp = sp;
    regs.pc = boot;
    regs.tpidr = tsd;
    // Confine the process (docs/security.md) before the first guest instruction.
    // what the network looks like, while /etc and the interface ioctls are open
    super::net::snapshot();
    crate::confine::sim::confine(root, &exe_path)?;
    crate::trace!("entering dyld_sim");
    super::prof::mark("enter dyld_sim");
    trap::enter(&regs)
}

/// Guest environment strings on the initial stack: (address, room for
/// `NAME=value`, not counting the final NUL).
pub static ENV_STRINGS: std::sync::Mutex<Vec<(u64, usize)>> = std::sync::Mutex::new(Vec::new());

pub fn entropy() -> u64 {
    let mut v = 0u64;
    unsafe { sys::getentropy(&mut v as *mut u64 as *mut c_void, 8) };
    v
}

/// A new Simulator device's global preferences: its locale and language
/// (en_US unless SABLE_LOCALE names another, such as de_DE), written once
/// into the home when it has none. Without them CoreFoundation fell back to
/// a region whose weeks start on Monday, and date pickers, number and date
/// formats differed from the Simulator's.
fn global_preferences(home: &str) {
    let dir = format!("{home}/Library/Preferences");
    let path = format!("{dir}/.GlobalPreferences.plist");
    if std::path::Path::new(&path).exists() {
        return;
    }
    let locale = std::env::var("SABLE_LOCALE")
        .ok()
        .filter(|l| {
            !l.is_empty()
                && l.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .unwrap_or_else(|| "en_US".into());
    let language = locale.replace('_', "-");
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>AppleLocale</key>\n\t<string>{locale}</string>\n\
         \t<key>AppleLanguages</key>\n\t<array>\n\t\t<string>{language}</string>\n\t</array>\n\
         \t<key>AppleKeyboards</key>\n\t<array>\n\t\t<string>{locale}@sw=QWERTY;hw=Automatic</string>\n\t</array>\n\
         </dict>\n</plist>\n"
    );
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&path, plist);
}
