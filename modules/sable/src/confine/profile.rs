//! Confinement for the profile engines (`sable run`: interp and native on
//! arm64; interp, jit and xjit on x86_64). They need far less than the real
//! runtime (policy::profile): Landlock limits them to their frames directory,
//! and anything refused raises SIGSYS, which this handler reports before the
//! process exits with status 159.
use crate::Result;
use std::path::Path;

unsafe extern "C" {
    fn sigaction(sig: i32, act: *const u8, old: *mut u8) -> i32;
    fn write(fd: i32, buf: *const std::ffi::c_void, len: usize) -> isize;
    fn _exit(code: i32) -> !;
}

extern "C" fn denied(_sig: i32, info: *mut u8, _uc: *mut u8) {
    // SAFETY: SIGSYS siginfo carries si_syscall at offset 24; only
    // async-signal-safe write/_exit are used.
    unsafe {
        let nr = info.add(24).cast::<i32>().read();
        let mut msg = [0u8; 48];
        let prefix = b"sable: seccomp denied syscall ";
        msg[..prefix.len()].copy_from_slice(prefix);
        let mut digits = [0u8; 10];
        let (mut v, mut n) = (nr.unsigned_abs(), 0);
        loop {
            digits[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for k in 0..n {
            msg[prefix.len() + k] = digits[n - 1 - k];
        }
        msg[prefix.len() + n] = b'\n';
        write(2, msg.as_ptr().cast(), prefix.len() + n + 1);
        _exit(159);
    }
}

/// Confine the calling process (all threads created later too). `frames`
/// is the only directory it may still write.
pub fn install(frames: Option<&Path>) -> Result<()> {
    let mut act = [0u8; 152];
    act[..8].copy_from_slice(&(denied as *const () as usize).to_le_bytes());
    act[136..140].copy_from_slice(&4i32.to_le_bytes()); // SA_SIGINFO
    // SAFETY: a valid struct sigaction image.
    if unsafe { sigaction(31, act.as_ptr(), std::ptr::null_mut()) } != 0 {
        return Err("seccomp: SIGSYS handler".into());
    }
    let mut spec = super::Spec::new(super::Role::Profile);
    spec.network = super::Network::Off;
    if let Some(f) = frames {
        spec.rw(f);
    }
    let report = super::apply(&spec)?;
    if std::env::var_os("SABLE_SANDBOX_VERBOSE").is_some() {
        eprintln!("sable: {}", report.summary());
    }
    Ok(())
}

/// `sable xjit FILE.elf`: confine once the program is loaded and the code
/// cache exists. It may read the ELF and read and write the working
/// directory and TMPDIR (the benchmarks it runs use stdio and cwd files).
pub fn install_runner(elf: &Path) -> Result<()> {
    let mut act = [0u8; 152];
    act[..8].copy_from_slice(&(denied as *const () as usize).to_le_bytes());
    act[136..140].copy_from_slice(&4i32.to_le_bytes()); // SA_SIGINFO
    // SAFETY: a valid struct sigaction image.
    if unsafe { sigaction(31, act.as_ptr(), std::ptr::null_mut()) } != 0 {
        return Err("seccomp: SIGSYS handler".into());
    }
    let mut spec = super::Spec::new(super::Role::Runner);
    spec.network = super::Network::Off;
    spec.ro(elf);
    if let Ok(d) = std::env::current_dir() {
        spec.rw(d);
    }
    spec.rw(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let report = super::apply(&spec)?;
    if std::env::var_os("SABLE_SANDBOX_VERBOSE").is_some() {
        eprintln!("sable: {}", report.summary());
    }
    Ok(())
}
