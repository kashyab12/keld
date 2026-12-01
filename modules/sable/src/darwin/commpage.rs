//! The arm64 commpage (xnu osfmk/arm/cpu_capabilities.h): one read-write and
//! one read-only page at fixed addresses that libSystem reads directly.

use super::sys;
use std::ffi::c_void;

pub const RW_BASE: u64 = 0x0000_000F_FFFF_C000;
pub const RO_BASE: u64 = 0x0000_000F_FFFF_4000;

/// The CPUs this phone may use: the process's affinity mask, capped by its
/// cgroup CPU quota (Rust's available_parallelism reads both), as a VM or a
/// container sees its CPUs. Unconstrained, every host CPU, as the real
/// Simulator reports. The guest sizes its parallelism by it (hw.ncpu,
/// hw.activecpu, QOS_MAX_PARALLELISM, the workqueue's constrained pool), so
/// a deployment gives each phone a CPU budget with taskset, a cgroup or
/// SABLE_CPUS=N.
/// Computed once, before the sandbox closes /sys.
pub fn ncpus() -> u8 {
    static N: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        if let Some(n) = std::env::var("SABLE_CPUS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
        {
            return n.min(64) as u8;
        }
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or_else(|_| (unsafe { sys::sysconf(84) }).max(1) as usize) // _SC_NPROCESSORS_ONLN
            .clamp(1, 64) as u8
    })
}

pub fn memsize() -> u64 {
    let pages = unsafe { sys::sysconf(85) } as u64; // _SC_PHYS_PAGES
    pages * 4096
}

pub fn map() -> Result<(), String> {
    for base in [RO_BASE, RW_BASE] {
        let p = unsafe {
            sys::mmap(
                base as *mut c_void,
                0x4000,
                sys::PROT_READ | sys::PROT_WRITE,
                sys::MAP_PRIVATE | sys::MAP_ANON | sys::MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        if p as u64 != base {
            return Err(format!("cannot map the commpage at {base:#x}"));
        }
        fill(base);
        super::mem::SPACE.lock().unwrap().record(
            base,
            0x4000,
            super::mem::Region {
                len: 0x4000,
                prot: 1,
                max_prot: 7,
                path: Some("[commpage]".into()),
                file_off: 0,
                backing: super::mem::PageBacking::Other,
                tag: 0,
            },
        );
    }
    // the guest only reads it
    for base in [RO_BASE, RW_BASE] {
        unsafe { sys::mprotect(base as *mut c_void, 0x4000, sys::PROT_READ) };
    }
    Ok(())
}

fn put<T: Copy>(base: u64, off: u64, v: T) {
    unsafe { std::ptr::write_unaligned((base + off) as *mut T, v) }
}

fn fill(base: u64) {
    let sig = b"commpage 64-bit\0";
    for (i, b) in sig.iter().enumerate() {
        put(base, i as u64, *b);
    }
    let n = ncpus();
    // _cpu_capabilities: a conservative ARMv8.2 set every Apple-silicon host
    // (and Linux guest on it) has: FP16, 64B lines, fast TLS, AdvSIMD (+HP cvt),
    // VFP, FMA, crypto, LSE, CRC32; number of CPUs in bits 16..23.
    let caps: u64 = 0x08
        | 0x20
        | 0x80
        | 0x100
        | 0x200
        | 0x400
        | 0x2000
        | 0x0100_0000
        | 0x0200_0000
        | 0x0400_0000
        | ((n as u64) << 16)
        | if n == 1 { 0x8000 } else { 0 };
    put(base, 0x010, caps);
    put(base, 0x01E, 3u16); // version
    put(base, 0x020, caps as u32);
    put(base, 0x022, n); // ncpus
    put(base, 0x024, 14u8); // user page shift 32
    put(base, 0x025, 14u8); // user page shift 64
    put(base, 0x026, 64u16); // cache line
    put(base, 0x02F, 1u8); // clusters
    put(base, 0x034, n);
    put(base, 0x035, n);
    put(base, 0x036, n);
    put(base, 0x037, 14u8); // kernel page shift
    put(base, 0x038, memsize());
    put(base, 0x080, 0xfa33415eu32); // CPUFAMILY_ARM_FIRESTORM_ICESTORM (memcpy variants)
    put(base, 0x088, 0u64); // timebase offset
    put(base, 0x090, 1u8); // user timebase: CNTVCT_EL0 readable
    put(base, 0x091, 1u8); // continuous hw clock
    put(base, 0x098, 0u64);
    put(base, 0x0A0, boottime_usec());
    put(base, 0x0A8, 0u64);
    put(base, 0x0C8, 0u8); // approx time unsupported
    for cpu in 0..n as u64 {
        put(base, 0x200 + cpu, 0u8);
    }
}

fn boottime_usec() -> u64 {
    let real = sys::now_ns(0);
    let mono = sys::now_ns(7); // CLOCK_BOOTTIME
    (real.saturating_sub(mono)) / 1000
}

/// mach_timebase_info numer/denom for the host counter frequency.
pub fn timebase() -> (u32, u32) {
    let f = sys::cntfrq();
    // ticks * numer / denom = ns
    let g = gcd(1_000_000_000, f);
    ((1_000_000_000 / g) as u32, (f / g) as u32)
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

pub fn abs_time() -> u64 {
    sys::cntvct()
}
