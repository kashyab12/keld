//! The macOS host dyld's side of the dyld_sim contract: the version-18
//! `dyld::SyscallHelpers` table (dyld/dyldSyscallInterface.h). Each entry is a
//! tiny guest stub `movz/movk x16, #(BASE+i); svc #0x80; ret`, so a call from
//! dyld_sim arrives in `call` with its C arguments still in x0..x7.

use super::trap::Frame;
use super::{Ret, bsd, mach, mem, rd64, read_cstr, wr32, wr64};
use std::collections::HashMap;
use std::sync::{Condvar, Mutex};

pub const BASE: u64 = 0x0AB1_0000;

pub const NAMES: &[&str] = &[
    "open",
    "close",
    "pread",
    "write",
    "mmap",
    "munmap",
    "madvise",
    "stat",
    "fcntl",
    "ioctl",
    "issetugid",
    "getcwd",
    "realpath",
    "vm_allocate",
    "vm_deallocate",
    "vm_protect",
    "vlog",
    "vwarn",
    "pthread_mutex_lock",
    "pthread_mutex_unlock",
    "mach_thread_self",
    "mach_port_deallocate",
    "task_self_trap",
    "mach_timebase_info",
    "OSAtomicCompareAndSwapPtrBarrier",
    "OSMemoryBarrier",
    "getProcessInfo",
    "errnoAddress",
    "mach_absolute_time",
    "thread_switch",
    "opendir",
    "readdir_r",
    "closedir",
    "coresymbolication_load_notifier",
    "coresymbolication_unload_notifier",
    "proc_regionfilename",
    "getpid",
    "mach_port_insert_right",
    "mach_port_allocate",
    "mach_msg",
    "abort_with_payload",
    "task_register_dyld_image_infos",
    "task_unregister_dyld_image_infos",
    "task_get_dyld_image_infos",
    "task_register_dyld_shared_cache_image_info",
    "task_register_dyld_set_dyld_state",
    "task_register_dyld_get_process_state",
    "task_info",
    "thread_info",
    "kdebug_is_enabled",
    "kdebug_trace",
    "kdebug_trace_string",
    "amfi_check_dyld_policy_self",
    "notifyMonitorOfMainCalled",
    "notifyMonitorOfImageListChanges",
    "mach_msg_destroy",
    "mach_port_construct",
    "mach_port_destruct",
    "fstat",
    "vm_copy",
    "task_dyld_process_info_notify_get",
    "fsgetpath",
    "getattrlistbulk",
    "getattrlist",
    "getfsstat",
    "notifyMonitorOfDyldBeforeInitializers",
    "sysctlbyname",
];

static PROCESS_INFO: Mutex<u64> = Mutex::new(0);

pub fn process_info() -> u64 {
    *PROCESS_INFO.lock().unwrap()
}
static ERRNO_POOL: Mutex<(u64, u64)> = Mutex::new((0, 0));

thread_local! {
    static ERRNO: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn errno_addr() -> u64 {
    ERRNO.with(|e| {
        if e.get() == 0 {
            let mut pool = ERRNO_POOL.lock().unwrap();
            if pool.0 == 0 || pool.0 + 8 > pool.1 {
                let a = mem::map_anon(None, mem::PAGE, 3, mem::PAGE, 0).expect("errno page");
                *pool = (a, a + mem::PAGE);
            }
            e.set(pool.0);
            pool.0 += 8;
        }
        e.get()
    })
}

/// Build the stubs and the table. Returns the table's address.
pub fn build(_stack_lo: u64, _stack_hi: u64) -> Result<u64, String> {
    let n = NAMES.len();
    let page =
        mem::map_anon(None, mem::PAGE * 2, 3, mem::PAGE, 0).map_err(|e| format!("helpers: {e}"))?;
    let table = page + mem::PAGE;
    wr64(table, 18);
    for i in 0..n {
        let stub = page + i as u64 * 16;
        let hi = ((BASE >> 16) & 0xffff) as u32;
        let words = [
            0xD2A0_0000 | (hi << 5) | 16,
            0xF280_0000 | ((i as u32) << 5) | 16,
            0xD400_1001,
            0xD65F_03C0,
        ];
        for (k, w) in words.iter().enumerate() {
            wr32(stub + k as u64 * 4, *w);
        }
        wr64(table + 8 + i as u64 * 8, stub);
    }
    mem::protect(page, mem::PAGE, 5).map_err(|e| format!("helpers protect: {e}"))?;
    record_name(page, "[sable host dyld helpers]");
    let info = mem::map_anon(None, mem::PAGE, 3, mem::PAGE, 0)
        .map_err(|e| format!("all_image_infos: {e}"))?;
    wr32(info, 17); // dyld_all_image_infos.version
    *PROCESS_INFO.lock().unwrap() = info;
    Ok(table)
}

fn record_name(addr: u64, name: &str) {
    let mut s = mem::SPACE.lock().unwrap();
    if let Some((k, r)) = s.find(addr) {
        s.record(
            k,
            r.len,
            mem::Region {
                path: Some(name.into()),
                ..r
            },
        );
    }
}

/// The first guest code run: call _dyld_sim_prepare (x9) with x0..x7 and the
/// 9th argument at [sp], then the returned start_sim(argc, argv, envp, apple),
/// then exit with its result.
pub fn bootstrap() -> Result<u64, String> {
    let page =
        mem::map_anon(None, mem::PAGE, 3, mem::PAGE, 0).map_err(|e| format!("bootstrap: {e}"))?;
    let words = [
        0xD63F_0120u32, // blr x9
        0xAA00_03E9,    // mov x9, x0
        0xAA13_03E0,    // mov x0, x19
        0xAA14_03E1,    // mov x1, x20
        0xAA15_03E2,    // mov x2, x21
        0xAA16_03E3,    // mov x3, x22
        0xD63F_0120,    // blr x9
        0xD280_0030,    // movz x16, #1 (exit)
        0xD400_1001,    // svc #0x80
        0xD420_0020,    // brk #1
    ];
    for (k, w) in words.iter().enumerate() {
        wr32(page + k as u64 * 4, *w);
    }
    mem::protect(page, mem::PAGE, 5).map_err(|e| format!("bootstrap protect: {e}"))?;
    record_name(page, "[sable bootstrap]");
    Ok(page)
}

/// Convert a BSD-style result into a C return value with errno.
fn c_ret(r: Ret, fail: u64) -> Ret {
    match r {
        Ret::Ok(v) | Ret::Ok2(v, _) => Ret::Raw(v),
        Ret::Err(e) => {
            wr32(errno_addr(), e as u32);
            Ret::Raw(fail)
        }
        other => other,
    }
}

fn args(frame: &Frame) -> [u64; 8] {
    std::array::from_fn(|i| frame.x(i))
}

static MUTEXES: Mutex<Option<HashMap<u64, (i32, u32)>>> = Mutex::new(None);
static MUTEX_CV: Condvar = Condvar::new();

pub fn call(i: usize, frame: &mut Frame) -> Ret {
    let a = args(frame);
    let stack_arg = || rd64(frame.sp());
    let name = NAMES.get(i).copied().unwrap_or("?");
    let r = call_inner(i, name, &a, stack_arg(), frame);
    if super::TRACE.load(std::sync::atomic::Ordering::Relaxed) && name != "errnoAddress" {
        let v = match &r {
            Ret::Raw(v) => format!("{v:#x}"),
            _ => "?".into(),
        };
        let p = if matches!(name, "open" | "stat" | "realpath") {
            format!(" \"{}\"", read_cstr(a[0]))
        } else {
            String::new()
        };
        let e = if v == "0xffffffffffffffff" {
            format!(" errno {}", super::rd32(errno_addr()))
        } else {
            String::new()
        };
        super::log(&format!(
            "helper {name}({:#x}, {:#x}, {:#x}, {:#x}){p} = {v}{e}",
            a[0], a[1], a[2], a[3]
        ));
    }
    r
}

fn call_inner(i: usize, name: &str, a: &[u64; 8], sarg: u64, frame: &mut Frame) -> Ret {
    let a = *a;
    let stack_arg = || sarg;
    match name {
        "open" => c_ret(
            bsd::call(5, &[a[0], a[1], stack_arg(), 0, 0, 0, 0, 0], frame),
            u64::MAX,
        ),
        "close" => c_ret(bsd::call(6, &a, frame), u64::MAX),
        "pread" => c_ret(bsd::call(153, &a, frame), u64::MAX),
        "write" => c_ret(bsd::call(4, &a, frame), u64::MAX),
        "mmap" => c_ret(bsd::call(197, &a, frame), u64::MAX),
        "munmap" => c_ret(bsd::call(73, &a, frame), u64::MAX),
        "madvise" => c_ret(bsd::call(75, &a, frame), u64::MAX),
        "stat" => c_ret(bsd::call(338, &a, frame), u64::MAX),
        "fstat" => c_ret(bsd::call(339, &a, frame), u64::MAX),
        "fcntl" => c_ret(
            bsd::call(92, &[a[0], a[1], stack_arg(), 0, 0, 0, 0, 0], frame),
            u64::MAX,
        ),
        "ioctl" => c_ret(
            bsd::call(54, &[a[0], a[1], stack_arg(), 0, 0, 0, 0, 0], frame),
            u64::MAX,
        ),
        "issetugid" => Ret::Raw(0),
        "getpid" => c_ret(bsd::call(20, &a, frame), u64::MAX),
        "getcwd" => match bsd::getcwd_into(a[0], a[1]) {
            Ok(()) => Ret::Raw(a[0]),
            Err(e) => {
                wr32(errno_addr(), e as u32);
                Ret::Raw(0)
            }
        },
        "realpath" => match bsd::realpath_into(a[0], a[1]) {
            Ok(()) => Ret::Raw(a[1]),
            Err(e) => {
                wr32(errno_addr(), e as u32);
                Ret::Raw(0)
            }
        },
        "vm_allocate" => mach::trap(10, frame),
        "vm_deallocate" => mach::trap(12, frame),
        "vm_protect" => mach::trap(14, frame),
        "mach_thread_self" => mach::trap(27, frame),
        "mach_port_deallocate" => mach::trap(18, frame),
        "task_self_trap" => mach::trap(28, frame),
        "mach_timebase_info" => mach::trap(89, frame),
        "mach_port_insert_right" => mach::trap(21, frame),
        "mach_port_allocate" => mach::trap(16, frame),
        "mach_port_construct" => mach::trap(24, frame),
        "mach_port_destruct" => mach::trap(25, frame),
        "mach_msg" => mach::trap(31, frame),
        "mach_msg_destroy" => Ret::Raw(0),
        "task_info" => Ret::Raw(mach::task_info(a[0] as u32, a[1] as u32, a[2], a[3]) as u64),
        "thread_info" => Ret::Raw(mach::thread_info(a[0] as u32, a[1] as u32, a[2], a[3]) as u64),
        "mach_absolute_time" => Ret::Raw(super::commpage::abs_time()),
        "thread_switch" => {
            unsafe { super::sys::sched_yield() };
            Ret::Raw(0)
        }
        "vlog" | "vwarn" => {
            let msg = format_va(&read_cstr(a[0]), a[1]);
            super::sys::write_all(2, msg.as_bytes());
            Ret::Raw(0)
        }
        "pthread_mutex_lock" => {
            let me = unsafe { super::sys::gettid() };
            let mut g = MUTEXES.lock().unwrap();
            loop {
                let map = g.get_or_insert_with(HashMap::new);
                let e = map.entry(a[0]).or_insert((0, 0));
                if e.1 == 0 || e.0 == me {
                    e.0 = me;
                    e.1 += 1;
                    break;
                }
                g = MUTEX_CV.wait(g).unwrap();
            }
            Ret::Raw(0)
        }
        "pthread_mutex_unlock" => {
            let mut g = MUTEXES.lock().unwrap();
            if let Some(e) = g.get_or_insert_with(HashMap::new).get_mut(&a[0]) {
                e.1 = e.1.saturating_sub(1);
            }
            MUTEX_CV.notify_all();
            Ret::Raw(0)
        }
        "OSAtomicCompareAndSwapPtrBarrier" => {
            let p = unsafe { &*(a[2] as *const std::sync::atomic::AtomicU64) };
            let ok = p.compare_exchange(
                a[0],
                a[1],
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            );
            Ret::Raw(ok.is_ok() as u64)
        }
        "OSMemoryBarrier" => {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ret::Raw(0)
        }
        "getProcessInfo" => Ret::Raw(*PROCESS_INFO.lock().unwrap()),
        "errnoAddress" => Ret::Raw(errno_addr()),
        "proc_regionfilename" => {
            let space = mem::SPACE.lock().unwrap();
            match space.find(a[1]).and_then(|(_, r)| r.path) {
                Some(p) => {
                    let n = p.len().min(a[3] as usize);
                    super::wr_bytes(a[2], &p.as_bytes()[..n]);
                    Ret::Raw(n as u64)
                }
                None => Ret::Raw(0),
            }
        }
        "abort_with_payload" => {
            let reason = read_cstr(a[4]);
            super::log(&format!(
                "abort_with_payload: namespace {} code {:#x}: {reason}",
                a[0], a[1]
            ));
            super::exit(134)
        }
        "task_get_dyld_image_infos" => Ret::Raw(5),
        "task_dyld_process_info_notify_get" => {
            if a[1] != 0 {
                wr32(a[1], 0);
            }
            Ret::Raw(0)
        }
        "amfi_check_dyld_policy_self" => {
            if a[1] != 0 {
                wr64(a[1], 0xff);
            }
            Ret::Raw(0)
        }
        "kdebug_is_enabled" => Ret::Raw(0),
        "sysctlbyname" => c_ret(
            bsd::call(
                274,
                &[
                    a[0],
                    read_cstr(a[0]).len() as u64,
                    a[1],
                    a[2],
                    a[3],
                    a[4],
                    0,
                    0,
                ],
                frame,
            ),
            u64::MAX,
        ),
        "opendir" | "readdir_r" | "closedir" | "fsgetpath" | "getattrlistbulk" | "getattrlist"
        | "getfsstat" => {
            super::note("helper", i as i64, false);
            wr32(errno_addr(), 45);
            Ret::Raw(if name == "opendir" { 0 } else { u64::MAX })
        }
        "notifyMonitorOfDyldBeforeInitializers" => {
            super::prof::mark("dyld: before initializers");
            Ret::Raw(0)
        }
        "notifyMonitorOfMainCalled" => {
            super::prof::mark("dyld: main");
            super::zygote::serve_at_main();
            if std::env::var_os("SABLE_DEBUG_MAIN").is_some() {
                super::log(&format!("at main: guest threads {:?}, kq service {}", super::thread::guest_tids(), super::kq::service_started()));
                let tasks: Vec<String> = std::fs::read_dir("/proc/self/task").unwrap().map(|e| { let p = e.unwrap().path(); std::fs::read_to_string(p.join("comm")).unwrap_or_default().trim().to_string() + "/" + &p.file_name().unwrap().to_string_lossy() }).collect();
                let fds: Vec<String> = std::fs::read_dir("/proc/self/fd").unwrap().map(|e| { let p = e.unwrap().path(); format!("{}->{}", p.file_name().unwrap().to_string_lossy(), std::fs::read_link(&p).map(|l| l.to_string_lossy().into_owned()).unwrap_or_default()) }).collect();
                super::log(&format!("tasks {tasks:?}\nfds {fds:?}"));
            }
            Ret::Raw(0)
        }
        // notifications and registrations: success, nothing to do
        _ => Ret::Raw(0),
    }
}

/// printf with a Darwin arm64 va_list (every argument in its own 8-byte slot).
pub fn format_va(fmt: &str, mut va: u64) -> String {
    let mut next = || {
        let v = rd64(va);
        va += 8;
        v
    };
    format_with(fmt, &mut next)
}

pub fn format_with(fmt: &str, next: &mut dyn FnMut() -> u64) -> String {
    let b = fmt.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            out.push(b[i] as char);
            i += 1;
            continue;
        }
        i += 1;
        let mut spec = String::from("%");
        while i < b.len() && b"-+ #0123456789.*hlqzjtL".contains(&b[i]) {
            if b[i] == b'*' {
                spec.push_str(&(next() as i32).to_string());
            } else {
                spec.push(b[i] as char);
            }
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let c = b[i];
        i += 1;
        let long = spec.contains('l')
            || spec.contains('q')
            || spec.contains('z')
            || spec.contains('j')
            || spec.contains('t');
        let width: usize = spec
            .trim_start_matches(|c: char| {
                c == '%' || c == '-' || c == '0' || c == '+' || c == ' ' || c == '#'
            })
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|w| w.parse().ok())
            .unwrap_or(0);
        let s = match c {
            b'%' => "%".to_string(),
            b'd' | b'i' => {
                let v = next();
                if long {
                    (v as i64).to_string()
                } else {
                    (v as i32).to_string()
                }
            }
            b'u' => {
                let v = next();
                if long {
                    v.to_string()
                } else {
                    (v as u32).to_string()
                }
            }
            b'x' | b'X' => {
                let v = next();
                let v = if long { v } else { v as u32 as u64 };
                let s = format!("{v:x}");
                if c == b'X' { s.to_uppercase() } else { s }
            }
            b'o' => format!("{:o}", next()),
            b'p' => format!("{:#x}", next()),
            b's' => read_cstr(next()),
            b'c' => ((next() as u8) as char).to_string(),
            b'f' | b'g' | b'e' => format!("{}", f64::from_bits(next())),
            _ => format!("%{}", c as char),
        };
        let pad = width.saturating_sub(s.len());
        if spec.contains('-') {
            out.push_str(&s);
            out.push_str(&" ".repeat(pad));
        } else {
            let fill = if spec.starts_with("%0") { "0" } else { " " };
            out.push_str(&fill.repeat(pad));
            out.push_str(&s);
        }
    }
    out
}
