//! Confinement for the profile engines (`sable run`, interp and native).
//!
//! Native guest code shares the host process, so the process itself is the
//! isolation unit: the CLI runs one guest per process, finishes every setup step
//! (reading inputs, mapping and rewriting the image, opening the UI input) and
//! then confines itself (crate::confine): Landlock limits it to its frames
//! directory, and the seccomp allowlist (confine::policy::profile) to what the
//! host runtime needs. Rewritten guest `svc`s are serviced in Rust; guest code
//! that branches into glibc's `syscall` meets the same allowlist. The
//! interpreter gets the same confinement, although its guest never runs
//! natively. Anything refused raises SIGSYS; the handler reports the number
//! and exits 159.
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
    let mut spec = crate::confine::Spec::new(crate::confine::Role::Profile);
    spec.network = crate::confine::Network::Off;
    if let Some(f) = frames {
        spec.rw(f);
    }
    let report = crate::confine::apply(&spec)?;
    if std::env::var_os("SABLE_SANDBOX_VERBOSE").is_some() {
        eprintln!("sable: {}", report.summary());
    }
    Ok(())
}
