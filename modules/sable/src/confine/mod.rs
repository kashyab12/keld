//! Confinement of every engine process (docs/security.md has the threat
//! model and what each layer blocks).
//!
//! Every Sable engine process (`sable sim`, a zygote template and its forked
//! launches, `sable run` interp and native) confines itself once its own
//! setup is done and before the first guest instruction runs:
//!
//! 1. rlimits, and a cgroup of its own when SABLE_CGROUP names a delegated
//!    cgroup directory (`ns`);
//! 2. a private user namespace and, unless SABLE_NETWORK=on, a network
//!    namespace with only loopback (`ns`), when the host allows it;
//! 3. Landlock: the runtime and app read-only, its own data, cache and
//!    per-launch files read-write, nothing else; no TCP unless the network
//!    policy allows it; signals and abstract sockets scoped to itself
//!    (`landlock`);
//! 4. the host's code sealed (`mseal`), so the instruction-pointer test that
//!    routes guest calls cannot be fooled by rewriting host code (`seal`);
//! 5. the seccomp allowlist by number and argument, with W^X (`seccomp`,
//!    `policy`).
//!
//! SABLE_SANDBOX=off skips all of it (debugging), =strict refuses to run
//! when a layer cannot be applied; the default applies what the host allows
//! and says what it could not. SABLE_SECCOMP=off still turns off layer 5
//! alone, as before.

pub mod bpf;
pub mod landlock;
pub mod nr;
pub mod ns;
pub mod policy;
pub mod profile;
pub mod seal;
pub mod seccomp;
pub mod sim;

/// No host-split filter under xjit: guest calls never reach the host kernel.
///
/// # Safety
/// Nothing is read; the signature matches the aarch64 version.
#[cfg(target_arch = "x86_64")]
pub unsafe fn refused_host_call(
    _info: *const u8,
    _args: [u64; 3],
    _set_x0: impl FnOnce(u64),
) -> bool {
    false
}

pub use policy::{Network, Role};
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    On,
    Strict,
}

pub fn mode() -> Mode {
    match std::env::var("SABLE_SANDBOX").as_deref() {
        Ok("off") | Ok("0") => Mode::Off,
        Ok("strict") => Mode::Strict,
        _ => Mode::On,
    }
}

/// SABLE_NETWORK=off|loopback|on|open (default loopback). "on" and "open"
/// are the host's network for these layers; under "on" the Darwin socket
/// layer refuses private, link-local and metadata destinations
/// (darwin/net.rs `egress_refused`).
pub fn network() -> Network {
    match std::env::var("SABLE_NETWORK").as_deref() {
        Ok("off") => Network::Off,
        Ok("on") | Ok("open") => Network::On,
        _ => Network::Loopback,
    }
}

/// Threads of this process (0 when /proc cannot tell).
pub fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, |d| d.count())
}

/// What one process may touch.
#[derive(Clone, Debug)]
pub struct Spec {
    pub role: Role,
    pub network: Network,
    pub ro: Vec<PathBuf>,
    pub rw: Vec<PathBuf>,
    /// Single files read-write (frame ring, FIFOs) in directories shared
    /// with other apps.
    pub rw_files: Vec<PathBuf>,
    /// Real runtime: the host's executable ranges, snapshotted before any
    /// guest image was mapped.
    pub host_ranges: Option<Vec<(u64, u64)>>,
    /// Seccomp's action for a refused host call.
    pub deny: u32,
    /// Host code to seal, when not `host_ranges` (x86_64 sim: no IP test,
    /// but the snapshot before any guest image was mapped).
    pub seal: Option<Vec<(u64, u64)>>,
}

impl Spec {
    pub fn new(role: Role) -> Self {
        Spec {
            role,
            network: network(),
            ro: vec![],
            rw: vec![],
            rw_files: vec![],
            host_ranges: None,
            deny: bpf::RET_TRAP,
            seal: None,
        }
    }
    pub fn ro(&mut self, p: impl Into<PathBuf>) -> &mut Self {
        self.ro.push(p.into());
        self
    }
    pub fn rw(&mut self, p: impl Into<PathBuf>) -> &mut Self {
        self.rw.push(p.into());
        self
    }
    /// The directory holding `p` (which may not exist yet), read-write.
    pub fn rw_parent(&mut self, p: impl Into<PathBuf>) -> &mut Self {
        let p: PathBuf = p.into();
        if let Some(d) = p.parent() {
            self.rw.push(d.to_path_buf());
        }
        self
    }
}

/// Paths every engine process reads: devices, CPU topology (glibc's
/// sysconf, Rust's available_parallelism), and the cgroup limits.
fn common(rules: &mut landlock::Rules) {
    // Directory listing everywhere (names only, no file contents): Darwin
    // code opens "/" and other directories as the Simulator allows, and
    // Landlock cannot allow one directory without those beneath it.
    rules.add("/", landlock::READ_DIR);
    for d in ["/dev/null", "/dev/zero"] {
        rules.add(d, landlock::DEV);
    }
    for f in ["/dev/urandom", "/dev/random"] {
        rules.add(f, landlock::READ_FILE);
    }
    // The name databases Darwin's libinfo reads, as a Simulator process
    // reads the Mac's: getaddrinfo's hosts file and service names
    // ("http" -> 80). Missing ones are skipped.
    for f in ["/etc/hosts", "/etc/services", "/etc/protocols"] {
        rules.add(f, landlock::READ_FILE);
    }
    for d in ["/sys/devices/system/cpu", "/sys/fs/cgroup", "/proc/self"] {
        rules.add(d, landlock::RO);
    }
}

/// One line per layer, for the launch log.
#[derive(Default, Debug)]
pub struct Report {
    pub lines: Vec<String>,
    pub missing: Vec<String>,
}

impl Report {
    fn ok(&mut self, s: String) {
        self.lines.push(s);
    }
    fn miss(&mut self, layer: &str, why: String, mode: Mode) -> Result<(), String> {
        let s = format!("{layer}: not applied ({why})");
        if mode == Mode::Strict {
            return Err(format!("SABLE_SANDBOX=strict: {s}"));
        }
        self.missing.push(s);
        Ok(())
    }
    pub fn summary(&self) -> String {
        let mut s = format!("sandbox: {}", self.lines.join("; "));
        if !self.missing.is_empty() {
            s.push_str(&format!("; MISSING {}", self.missing.join("; ")));
        }
        s
    }
}

/// Whether this process installed the allowlist (a zygote child adds its own).
static SECCOMP_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The host ranges of the installed filter, for the SIGSYS handler.
static HOST: OnceLock<Vec<(u64, u64)>> = OnceLock::new();

/// What `early` did, folded into the report of `apply`.
static EARLY: std::sync::Mutex<Option<Report>> = std::sync::Mutex::new(None);

/// Layers 1-2 (rlimits, cgroup, namespaces): they need a single-threaded
/// process, so engines call this first thing, before any helper thread.
pub fn early(net: Network) -> Result<(), String> {
    let mode = mode();
    let mut r = Report::default();
    if mode != Mode::Off {
        layers_1_2(net, mode, &mut r)?;
    }
    *EARLY.lock().unwrap() = Some(r);
    Ok(())
}

fn layers_1_2(net: Network, mode: Mode, r: &mut Report) -> Result<(), String> {
    ns::rlimits();
    if let Ok(cg) = std::env::var("SABLE_CGROUP") {
        match ns::cgroup(&cg) {
            Ok(s) => r.ok(format!("cgroup {s}")),
            Err(e) => r.miss("cgroup", e, mode)?,
        }
    } else {
        r.miss("cgroup", "SABLE_CGROUP not set".into(), Mode::On)?;
    }
    if std::env::var("SABLE_USERNS").as_deref() != Ok("off") {
        match ns::isolate(net != Network::On) {
            Ok(s) => r.ok(s),
            Err(e) => {
                if net == Network::Loopback {
                    r.miss("loopback-only network", "no network namespace".into(), mode)?;
                }
                r.miss("user namespace", e, mode)?
            }
        }
    }
    Ok(())
}

/// Layers 3-5, applied to the calling process (and layers 1-2 too unless
/// `early` already ran).
pub fn apply(spec: &Spec) -> Result<Report, String> {
    let mode = mode();
    let early = EARLY.lock().unwrap().take();
    let ran_early = early.is_some();
    let mut r = early.unwrap_or_default();
    if mode == Mode::Off {
        r.miss("all layers", "SABLE_SANDBOX=off".into(), mode)?;
        route_only(spec, &mut r)?;
        return Ok(r);
    }
    if !ran_early {
        layers_1_2(spec.network, mode, &mut r)?;
    }
    let mut rules = landlock::Rules {
        paths: vec![],
        tcp: spec.network != Network::Off,
    };
    common(&mut rules);
    for p in &spec.ro {
        rules.add(p, landlock::RO);
    }
    for p in &spec.rw {
        rules.add(p, landlock::RW);
    }
    for p in &spec.rw_files {
        rules.add(
            p,
            landlock::READ_FILE | landlock::WRITE_FILE | landlock::TRUNCATE,
        );
    }
    match landlock::apply(&rules) {
        Ok(a) => {
            r.ok(format!("landlock ABI {}", a.abi));
            if a.abi < 6 {
                r.miss(
                    "signal and abstract-socket scope",
                    format!("Landlock ABI {} < 6", a.abi),
                    mode,
                )?;
            }
        }
        Err(e) => r.miss("landlock", e, mode)?,
    }
    let seal_ranges = match (&spec.seal, &spec.host_ranges) {
        (Some(r), _) | (None, Some(r)) => r.clone(),
        (None, None) => host_code_ranges(),
    };
    {
        let ranges = &seal_ranges;
        match seal::seal(ranges) {
            Ok(n) => r.ok(format!("host code sealed ({n} ranges)")),
            Err(e) => r.miss("mseal", e, mode)?,
        }
    }
    if std::env::var("SABLE_SECCOMP").as_deref() == Ok("off") {
        r.miss("seccomp allowlist", "SABLE_SECCOMP=off".into(), mode)?;
        route_only(spec, &mut r)?;
        return Ok(r);
    }
    let mut p = match spec.role {
        Role::Profile => policy::profile(),
        Role::Runner => policy::runner(),
        _ => policy::policy(spec.role, spec.network),
    };
    p.host_ranges = spec.host_ranges.clone();
    let prog = seccomp::program(&p, spec.deny)?;
    if let Some(h) = &spec.host_ranges {
        let _ = HOST.set(h.clone());
    }
    seccomp::install(&prog)?;
    SECCOMP_ON.store(true, std::sync::atomic::Ordering::Relaxed);
    r.ok(format!(
        "seccomp {} calls ({} instructions{})",
        p.entries.len(),
        prog.len(),
        if p.host_ranges.is_some() {
            ", guest calls trap"
        } else {
            ""
        }
    ));
    Ok(r)
}

/// Without the allowlist, a real-runtime process still needs its guest calls
/// routed to Sable: the instruction-pointer test alone, host calls allowed.
fn route_only(spec: &Spec, r: &mut Report) -> Result<(), String> {
    let Some(h) = &spec.host_ranges else {
        return Ok(());
    };
    let p = seccomp::Policy {
        entries: vec![],
        host_ranges: Some(h.clone()),
    };
    seccomp::install(&seccomp::program(&p, bpf::RET_ALLOW)?)?;
    r.ok("guest calls trap (no allowlist)".into());
    Ok(())
}

/// A narrowing layer for a forked zygote child: no more fork, and Landlock
/// limited to its own launch's files.
pub fn narrow_child(rw: &[PathBuf], rw_files: &[PathBuf]) -> Result<String, String> {
    if mode() == Mode::Off {
        return Ok("sandbox off".into());
    }
    let mut out = vec![];
    let mut rules = landlock::Rules {
        paths: vec![],
        tcp: network() != Network::Off,
    };
    common(&mut rules);
    let cfg = crate::darwin::config();
    rules.add(&cfg.root, landlock::RO);
    for p in rw {
        rules.add(p, landlock::RW);
    }
    for p in rw_files {
        rules.add(
            p,
            landlock::READ_FILE | landlock::WRITE_FILE | landlock::TRUNCATE,
        );
    }
    for p in narrow_ro() {
        rules.add(p, landlock::RO);
    }
    match landlock::apply(&rules) {
        Ok(a) => out.push(format!("landlock ABI {} (launch files only)", a.abi)),
        Err(e) if mode() == Mode::Strict => return Err(e),
        Err(e) => out.push(format!("landlock not narrowed ({e})")),
    }
    if SECCOMP_ON.load(std::sync::atomic::Ordering::Relaxed) {
        // the template's filter allows fork; a child's does not
        let mut p = policy::policy(Role::Sim, network());
        p.host_ranges = HOST.get().cloned();
        let prog = seccomp::program(&p, bpf::RET_TRAP)?;
        seccomp::install(&prog)?;
        out.push("seccomp without fork".into());
    }
    Ok(out.join("; "))
}

/// Read-only paths a template recorded for its children.
static NARROW_RO: OnceLock<Vec<PathBuf>> = OnceLock::new();
pub fn set_narrow_ro(v: Vec<PathBuf>) {
    let _ = NARROW_RO.set(v);
}
fn narrow_ro() -> Vec<PathBuf> {
    NARROW_RO.get().cloned().unwrap_or_default()
}

/// Executable ranges of this process (Sable, glibc, ld.so, the vDSO), from
/// /proc/self/maps, merged when contiguous.
pub fn host_exec_ranges() -> Vec<(u64, u64)> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for line in maps.lines() {
        let mut f = line.split_whitespace();
        let (Some(range), Some(perms)) = (f.next(), f.next()) else {
            continue;
        };
        // memfds (Sable's own libsystem images, xjit's code cache) are not
        // host code to seal or route: the guest's images, or remapped on fork;
        // x86's [vsyscall] page is the kernel's, not a mapping mseal can seal
        if !perms.contains('x') || line.contains("/memfd:") || line.contains("[vsyscall]") {
            continue;
        }
        let Some((a, b)) = range.split_once('-') else {
            continue;
        };
        let (Ok(a), Ok(b)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) else {
            continue;
        };
        match out.last_mut() {
            Some(last) if last.1 == a => last.1 = b,
            _ => out.push((a, b)),
        }
    }
    out
}

/// File-backed executable mappings and the vDSO: the host's own code, even
/// after anonymous guest code has been mapped (the profile engines).
pub fn host_code_ranges() -> Vec<(u64, u64)> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let mut out = Vec::new();
    for line in maps.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 6
            || !f[1].contains('x')
            || f[5].starts_with("/memfd:")
            || !(f[5].starts_with('/') || f[5] == "[vdso]")
        {
            continue;
        }
        if let Some((a, b)) = f[0].split_once('-')
            && let (Ok(a), Ok(b)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16))
        {
            out.push((a, b));
        }
    }
    out
}

#[cfg(target_arch = "aarch64")]
/// SIGSYS from host code means the allowlist refused a call: log it and
/// make the call fail with EPERM. Returns false for a guest call (or when no
/// host-split filter is installed). Async-signal-safe: no allocation, no
/// locks.
///
/// # Safety
/// `info` is the `siginfo_t` of a SIGSYS being handled.
pub unsafe fn refused_host_call(info: *const u8, args: [u64; 3], set_x0: impl FnOnce(u64)) -> bool {
    let Some(host) = HOST.get() else {
        return false;
    };
    // siginfo for SIGSYS: si_call_addr at 16, si_syscall at 24
    let (addr, nr) = unsafe {
        (
            (info.add(16) as *const u64).read_unaligned(),
            (info.add(24) as *const i32).read_unaligned(),
        )
    };
    // si_call_addr is the address after the svc
    let pc = addr.wrapping_sub(4);
    if !host.iter().any(|&(a, b)| pc >= a && pc < b) {
        return false;
    }
    let mut buf = [0u8; 224];
    let mut n = 0;
    let mut put = |s: &[u8]| {
        let k = s.len().min(buf.len() - n);
        buf[n..n + k].copy_from_slice(&s[..k]);
        n += k;
    };
    put(b"[sable] sandbox refused Linux syscall ");
    let mut d = [0u8; 12];
    put(dec(nr as u32 as u64, &mut d));
    let name = policy::name(nr as u32);
    if !name.is_empty() {
        put(b" (");
        put(name.as_bytes());
        put(b")");
    }
    put(b" from host code at 0x");
    let mut h = [0u8; 16];
    put(hex(pc, &mut h));
    for a in args {
        put(b" 0x");
        put(hex(a, &mut h));
    }
    put(b": EPERM\n");
    unsafe {
        crate::darwin::sys::raw(
            crate::darwin::sys::nr::WRITE,
            [2, buf.as_ptr() as u64, n as u64, 0, 0, 0],
        )
    };
    set_x0((-1i64) as u64); // -EPERM
    true
}

pub(crate) fn dec(mut v: u64, out: &mut [u8; 12]) -> &[u8] {
    let mut i = out.len();
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 || i == 0 {
            break;
        }
    }
    &out[i..]
}

#[cfg(target_arch = "aarch64")]
fn hex(v: u64, out: &mut [u8; 16]) -> &[u8] {
    for (i, o) in out.iter_mut().enumerate() {
        *o = b"0123456789abcdef"[((v >> (60 - 4 * i)) & 0xf) as usize];
    }
    &out[..]
}
