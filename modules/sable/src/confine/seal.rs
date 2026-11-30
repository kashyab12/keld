//! Seal the host's code with mseal(2) (Linux 6.10+): its mappings can no
//! longer be unmapped, remapped, made writable or replaced. The real-runtime
//! filter lets a syscall through only when it is issued from these ranges,
//! so sealing them means the code there is exactly what Sable loaded: guest
//! code cannot be written into a host range to gain that test.

const MSEAL: i64 = 462;

unsafe extern "C" {
    fn syscall(n: i64, ...) -> i64;
}

/// Seal each range; the number sealed, or why none could be.
pub fn seal(ranges: &[(u64, u64)]) -> Result<usize, String> {
    let mut n = 0;
    let mut last = None;
    for &(a, b) in ranges {
        let r = unsafe { syscall(MSEAL, a, b - a, 0u64) };
        if r == 0 {
            n += 1;
        } else {
            last = Some(std::io::Error::last_os_error());
        }
    }
    match (n, last) {
        (0, Some(e)) => Err(format!("mseal: {e}")),
        (_, Some(e)) => Err(format!(
            "mseal: {n} of {} ranges sealed ({e})",
            ranges.len()
        )),
        _ => Ok(n),
    }
}
