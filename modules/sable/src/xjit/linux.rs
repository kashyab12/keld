//! Run a static aarch64 Linux ELF on an x86-64 Linux host through xjit, the
//! way `qemu-aarch64` user mode does: guest addresses are host addresses,
//! guest threads are host threads, and the small set of syscalls such
//! programs use is translated to x86-64 numbers.
use super::{Exit, Jit, Options, State};
use std::sync::Arc;

unsafe extern "C" {
    fn syscall(n: i64, ...) -> i64;
}

const MAP_PRIVATE: i32 = 0x02;
const MAP_ANON: i32 = 0x20;
const MAP_FIXED_NOREPLACE: i32 = 0x10_0000;

fn page_down(v: u64) -> u64 {
    v & !0xfff
}
fn page_up(v: u64) -> u64 {
    (v + 0xfff) & !0xfff
}

struct Loaded {
    entry: u64,
    phdr: u64,
    phnum: u64,
    brk: u64,
}

fn load(elf: &[u8]) -> Result<Loaded, String> {
    let u16_at = |o: usize| u16::from_le_bytes(elf[o..o + 2].try_into().unwrap());
    let u32_at = |o: usize| u32::from_le_bytes(elf[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(elf[o..o + 8].try_into().unwrap());
    if elf.len() < 64 || &elf[..4] != b"\x7fELF" || elf[4] != 2 || u16_at(18) != 183 {
        return Err("not a 64-bit aarch64 ELF".into());
    }
    let etype = u16_at(16);
    let phoff = u64_at(32) as usize;
    let phentsize = u16_at(54) as usize;
    let phnum = u16_at(56) as usize;
    // ET_DYN (static-pie) is loaded at a fixed bias.
    let bias = if etype == 3 { 0x5500_0000_0000u64 } else { 0 };
    let mut brk = 0;
    let mut phdr = 0;
    for i in 0..phnum {
        let o = phoff + i * phentsize;
        let kind = u32_at(o);
        let off = u64_at(o + 8);
        let vaddr = u64_at(o + 16) + bias;
        let filesz = u64_at(o + 32);
        let memsz = u64_at(o + 40);
        if kind == 3 {
            return Err("dynamically linked ELF (PT_INTERP) is not supported".into());
        }
        if kind == 6 {
            phdr = vaddr;
        }
        if kind != 1 || memsz == 0 {
            continue;
        }
        let start = page_down(vaddr);
        let end = page_up(vaddr + memsz);
        let p = super::map_anon(
            start,
            (end - start) as usize,
            MAP_PRIVATE | MAP_ANON | MAP_FIXED_NOREPLACE,
        ) as *mut u8;
        if p as u64 != start {
            // Overlap with the previous segment's last page is fine.
            if p as isize != -1 {
                return Err(format!("segment at {start:#x} mapped elsewhere"));
            }
            let first = page_up(start + 1);
            if first < end {
                let q = super::map_anon(
                    first,
                    (end - first) as usize,
                    MAP_PRIVATE | MAP_ANON | MAP_FIXED_NOREPLACE,
                ) as *mut u8;
                if q as u64 != first {
                    return Err(format!(
                        "cannot map segment at {start:#x}: {}",
                        std::io::Error::last_os_error()
                    ));
                }
            }
        }
        let bytes = elf
            .get(off as usize..(off + filesz) as usize)
            .ok_or("segment outside file")?;
        // SAFETY: the destination range was just mapped RW.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), vaddr as *mut u8, bytes.len()) };
        brk = brk.max(end);
        if phdr == 0 && off == 0 {
            phdr = vaddr + phoff as u64;
        }
    }
    Ok(Loaded {
        entry: u64_at(24) + bias,
        phdr,
        phnum: phnum as u64,
        brk,
    })
}

struct Process {
    jit: Arc<Jit>,
    brk: std::sync::Mutex<(u64, u64)>,
}

fn host_tid() -> u64 {
    // SAFETY: gettid.
    unsafe { syscall(186) as u64 }
}

/// Build the initial stack: argc, argv, envp, auxv, strings.
fn initial_stack(args: &[String], l: &Loaded) -> Result<u64, String> {
    let size = 8usize << 20;
    let base = super::map_anon(0, size, MAP_PRIVATE | MAP_ANON) as *mut u8;
    if base as isize == -1 {
        return Err("stack mmap failed".into());
    }
    let top = base as u64 + size as u64;
    let mut sp = top;
    let mut push_bytes = |b: &[u8]| {
        sp -= b.len() as u64;
        // SAFETY: inside the stack mapping.
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), sp as *mut u8, b.len()) };
        sp
    };
    let random = push_bytes(&[0x5a; 16]);
    let platform = push_bytes(b"aarch64\0");
    let mut argv = Vec::new();
    for a in args {
        let mut s = a.clone().into_bytes();
        s.push(0);
        argv.push(push_bytes(&s));
    }
    let envs: Vec<String> = std::env::vars()
        .filter(|(k, _)| !k.starts_with("SABLE_XJIT"))
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let mut envp = Vec::new();
    for e in &envs {
        let mut s = e.clone().into_bytes();
        s.push(0);
        envp.push(push_bytes(&s));
    }
    let auxv: [(u64, u64); 9] = [
        (3, l.phdr),    // AT_PHDR
        (4, 56),        // AT_PHENT
        (5, l.phnum),   // AT_PHNUM
        (6, 4096),      // AT_PAGESZ
        (9, l.entry),   // AT_ENTRY
        (25, random),   // AT_RANDOM
        (15, platform), // AT_PLATFORM
        (16, 0),        // AT_HWCAP: no optional features advertised
        (0, 0),
    ];
    let words = 1 + argv.len() + 1 + envp.len() + 1 + auxv.len() * 2;
    sp = (sp - words as u64 * 8) & !15;
    let mut at = sp;
    let mut put = |v: u64| {
        // SAFETY: inside the stack mapping.
        unsafe { (at as *mut u64).write(v) };
        at += 8;
    };
    put(args.len() as u64);
    argv.iter().for_each(|&p| put(p));
    put(0);
    envp.iter().for_each(|&p| put(p));
    put(0);
    for (k, v) in auxv {
        put(k);
        put(v);
    }
    Ok(sp)
}

/// Run the ELF; returns the guest exit status.
pub fn run(path: &str, args: &[String]) -> Result<i32, String> {
    let elf = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let l = load(&elf)?;
    super::HELPER_STATS.store(
        std::env::var_os("SABLE_XJIT_HELPER_STATS").is_some(),
        std::sync::atomic::Ordering::Relaxed,
    );
    let jit = Jit::new(Options {
        identity: true,
        ..Options::from_env()
    })?;
    // loaded, and the code cache exists: confine before guest code runs
    if std::env::var("SABLE_SECCOMP").as_deref() != Ok("off") {
        crate::confine::profile::install_runner(std::path::Path::new(path))?;
    }
    let p = Arc::new(Process {
        jit,
        brk: std::sync::Mutex::new((l.brk, l.brk)),
    });
    let mut st = State {
        pc: l.entry,
        sp: initial_stack(args, &l)?,
        ..State::default()
    };
    let code = thread_main(&p, &mut st, None);
    if std::env::var_os("SABLE_XJIT_STATS").is_some() {
        let s = p.jit.stats();
        eprintln!(
            "xjit: {} blocks, {} guest instructions, {} code bytes, exits next/link/indirect {:?}",
            s.blocks, s.guest_instructions, s.code_bytes, s.exits
        );
    }
    Ok(code)
}

/// Run one guest thread until it exits. Returns the exit status.
fn thread_main(p: &Arc<Process>, st: &mut State, clear_tid: Option<u64>) -> i32 {
    let mut table = vec![[u64::MAX, 0u64]; super::IBTC_ENTRIES];
    st.ibtc = table.as_mut_ptr();
    let mut clear_tid = clear_tid;
    let code = loop {
        match p.jit.run(st) {
            Ok(Exit::Svc(_)) => match syscall_dispatch(p, st, &mut clear_tid) {
                Ok(None) => {}
                Ok(Some(code)) => break code,
                Err(e) => {
                    eprintln!("xjit: {e}");
                    std::process::exit(125);
                }
            },
            Ok(Exit::Undefined(w)) => {
                eprintln!(
                    "xjit: undefined or unsupported instruction {w:#010x} at {:#x}",
                    st.pc
                );
                std::process::exit(132);
            }
            Ok(Exit::Brk(imm)) => {
                eprintln!("xjit: brk #{imm:#x} at {:#x}", st.pc);
                std::process::exit(133);
            }
            Ok(other) => {
                eprintln!("xjit: stopped ({other:?}) at {:#x}", st.pc);
                std::process::exit(134);
            }
            Err(e) => {
                eprintln!("xjit: {e}");
                std::process::exit(125);
            }
        }
    };
    st.ibtc = std::ptr::null_mut();
    drop(table);
    code
}

/// SAFETY wrapper for raw host syscalls with up to six arguments.
fn sys(n: i64, a: &[u64]) -> u64 {
    let g = |i: usize| a.get(i).copied().unwrap_or(0);
    // SAFETY: arguments come from the guest, whose memory is ours; the
    // calls below are the ones that are safe to pass through.
    unsafe { syscall(n, g(0), g(1), g(2), g(3), g(4), g(5)) as u64 }
}

fn syscall_dispatch(
    p: &Arc<Process>,
    st: &mut State,
    clear_tid: &mut Option<u64>,
) -> Result<Option<i32>, String> {
    let nr = st.x[8];
    let a = [st.x[0], st.x[1], st.x[2], st.x[3], st.x[4], st.x[5]];
    let enosys = (-38i64) as u64;
    let r: u64 = match nr {
        63 => sys(0, &a[..3]),                                    // read
        64 => sys(1, &a[..3]),                                    // write
        65 => sys(19, &a[..3]),                                   // readv
        66 => sys(20, &a[..3]),                                   // writev
        56 => sys(257, &a[..4]),                                  // openat
        57 => sys(3, &a[..1]),                                    // close
        62 => sys(8, &a[..3]),                                    // lseek
        29 => sys(16, &a[..3]),                                   // ioctl
        222 => sys(9, &[a[0], a[1], a[2] & 3, a[3], a[4], a[5]]), // mmap (no host exec)
        215 => sys(11, &a[..2]),                                  // munmap
        226 => sys(10, &[a[0], a[1], a[2] & 3]),                  // mprotect (no host exec)
        216 => sys(25, &a[..5]),                                  // mremap
        233 => sys(28, &a[..3]),                                  // madvise
        113 => sys(228, &a[..2]),                                 // clock_gettime
        114 => sys(229, &a[..2]),                                 // clock_getres
        169 => sys(96, &a[..2]),                                  // gettimeofday
        101 => sys(35, &a[..2]),                                  // nanosleep
        115 => sys(230, &a[..4]),                                 // clock_nanosleep
        98 => sys(202, &a),                                       // futex
        124 => sys(24, &[]),                                      // sched_yield
        278 => sys(318, &a[..3]),                                 // getrandom
        172 => sys(39, &[]),                                      // getpid
        173 => sys(110, &[]),                                     // getppid
        174 => sys(102, &[]),
        175 => sys(107, &[]),
        176 => sys(104, &[]),
        177 => sys(108, &[]),
        178 => host_tid(), // gettid
        96 => {
            // set_tid_address
            *clear_tid = Some(a[0]);
            host_tid()
        }
        99 | 134 | 135 | 131 | 129 | 132 | 293 | 167 => 0, // robust list, signals, rseq, prctl
        261 => enosys,                                     // prlimit64
        160 => {
            let r = sys(63, &a[..1]);
            if r == 0 {
                let m = (a[0] + 65 * 4) as *mut u8;
                // SAFETY: utsname.machine inside the guest's buffer.
                unsafe { std::ptr::copy_nonoverlapping(c"aarch64".as_ptr().cast(), m, 8) };
            }
            r
        }
        214 => {
            // brk
            let mut b = p.brk.lock().unwrap();
            let want = a[0];
            if want > b.1 && want < b.0 + (1 << 30) {
                let end = page_up(want);
                let cur = page_up(b.1);
                if end > cur {
                    let m = super::map_anon(
                        cur,
                        (end - cur) as usize,
                        MAP_PRIVATE | MAP_ANON | MAP_FIXED_NOREPLACE,
                    ) as *mut u8;
                    if m as u64 == cur {
                        b.1 = want;
                    }
                } else {
                    b.1 = want;
                }
            } else if want >= b.0 && want <= b.1 {
                b.1 = want;
            }
            b.1
        }
        220 => clone(p, st, a)?,
        93 | 94 => {
            let code = a[0] as i32;
            if nr == 94 {
                use std::io::Write;
                let _ = std::io::stdout().flush();
                let s = p.jit.stats();
                if std::env::var_os("SABLE_XJIT_STATS").is_some() {
                    eprintln!(
                        "xjit: {} blocks, {} guest instructions, {} code bytes, exits next/link/indirect {:?}",
                        s.blocks, s.guest_instructions, s.code_bytes, s.exits
                    );
                }
                super::helper_report();
                std::process::exit(code & 0xff);
            }
            if let Some(addr) = clear_tid.take()
                && addr != 0
            {
                // SAFETY: guest-provided aligned tid word; then FUTEX_WAKE.
                unsafe { (addr as *mut u32).write_volatile(0) };
                sys(202, &[addr, 1, i32::MAX as u64]);
            }
            return Ok(Some(code));
        }
        _ => {
            if std::env::var_os("SABLE_XJIT_TRACE").is_some() {
                eprintln!("xjit: unsupported syscall {nr}");
            }
            enosys
        }
    };
    st.x[0] = r;
    Ok(None)
}

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x1_0000;
const CLONE_SETTLS: u64 = 0x8_0000;
const CLONE_PARENT_SETTID: u64 = 0x10_0000;
const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
const CLONE_CHILD_SETTID: u64 = 0x100_0000;

fn clone(p: &Arc<Process>, st: &State, a: [u64; 6]) -> Result<u64, String> {
    let flags = a[0];
    if flags & (CLONE_VM | CLONE_THREAD) != CLONE_VM | CLONE_THREAD {
        return Ok((-38i64) as u64); // fork/vfork not supported
    }
    let mut child = st.clone();
    child.x[0] = 0;
    if a[1] != 0 {
        child.sp = a[1];
    }
    if flags & CLONE_SETTLS != 0 {
        child.tpidr = a[3];
    }
    child.excl_size = 0;
    let (ptid, ctid) = (a[2], a[4]);
    let clear = (flags & CLONE_CHILD_CLEARTID != 0).then_some(ctid);
    let (tx, rx) = std::sync::mpsc::channel();
    let proc = Arc::clone(p);
    std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(move || {
            let tid = host_tid();
            if flags & CLONE_CHILD_SETTID != 0 {
                // SAFETY: guest tid word.
                unsafe { (ctid as *mut u32).write_volatile(tid as u32) };
            }
            if flags & CLONE_PARENT_SETTID != 0 {
                // SAFETY: guest tid word; written before the parent returns.
                unsafe { (ptid as *mut u32).write_volatile(tid as u32) };
            }
            let _ = tx.send(tid);
            let mut child = child;
            thread_main(&proc, &mut child, clear);
        })
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())
}
