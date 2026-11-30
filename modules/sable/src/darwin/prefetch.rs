//! Cold-start prefetch of the runtime's files.
//!
//! With the page cache cold, a launch faults in the shared cache and the
//! runtime's other files one page at a time, each a disk round trip (about
//! 4 s for SandboxDemo on EBS; it touches about 500 MB). The first launch of
//! an app records which file ranges it had touched by its first frame (the
//! pages present in its own page tables, from /proc/self/pagemap, over
//! Sable's file mappings: not mincore, which would also count what other
//! processes left in the page cache) in `SABLE_SIM_CACHE`; later
//! launches ask the kernel to read those ranges ahead (`POSIX_FADV_WILLNEED`)
//! from a host thread as soon as they start, so the reads go out in parallel
//! and in file order while dyld_sim is still starting.
//!
//! The files the launch opened (plists, bundle Info.plists, fonts) are
//! recorded too, and later launches open them from 8 threads at once.
//!
//! Keyed by the runtime root, its build and the executable. Nothing is
//! recorded without SABLE_SIM_CACHE; SABLE_SIM_PREFETCH=0 turns it off.

use super::sys;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

unsafe extern "C" {
    fn posix_fadvise(fd: i32, off: i64, len: i64, advice: i32) -> i32;
}

const POSIX_FADV_WILLNEED: i32 = 3;
/// Ranges closer than this are merged (fewer, larger reads).
const GAP: u64 = 256 << 10;

fn enabled() -> bool {
    std::env::var("SABLE_SIM_PREFETCH").as_deref() != Ok("0")
}

fn list_path(root: &str, build: &str, exe: &str) -> Option<String> {
    let dir = std::env::var("SABLE_SIM_CACHE").ok()?;
    let mut h: u64 = 0xcbf29ce484222325;
    for b in root.bytes().chain(build.bytes()).chain(exe.bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    Some(format!("{dir}/prefetch-{h:016x}.txt"))
}

static LIST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
/// While recording (no list yet): files opened under the runtime root.
static RECORDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A successful open by the guest (absolute paths only, recorded while no
/// list exists yet).
pub fn note_open(path: u64) {
    if !RECORDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let p = super::read_cstr(path);
    if p.starts_with('/') {
        OPENED.lock().unwrap().push(p);
    }
}

/// At launch: start reading the recorded ranges, or arrange to record them.
pub fn start(root: &str, build: &str, exe: &str) {
    if !enabled() {
        return;
    }
    let path = list_path(root, build, exe);
    let _ = LIST.set(path.clone());
    let Some(path) = path else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        RECORDING.store(true, std::sync::atomic::Ordering::Relaxed);
        return;
    };
    // files the launch opened: their inodes, directories and contents, read
    // from a few threads at once (each cold open is a disk round trip)
    let opens: Vec<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("open ").map(str::to_string))
        .collect();
    let opens = std::sync::Arc::new(opens);
    let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for _ in 0..8 {
        let (opens, next) = (opens.clone(), next.clone());
        super::thread::spawn_host("prefetch-open", move || {
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(p) = opens.get(i) else {
                    break;
                };
                if let Ok(f) = std::fs::File::open(p) {
                    unsafe { posix_fadvise(f.as_raw_fd(), 0, 2 << 20, POSIX_FADV_WILLNEED) };
                }
            }
        });
    }
    super::thread::spawn_host("prefetch", move || {
        let t0 = super::prof::now_ns();
        let mut bytes = 0u64;
        // lines: `FILE` then `OFFSET LENGTH` ranges for it
        let mut cur: Option<std::fs::File> = None;
        for line in text.lines() {
            if let Some(f) = line.strip_prefix("file ") {
                cur = std::fs::File::open(f).ok();
                continue;
            }
            let (Some(file), Some((o, l))) = (&cur, line.split_once(' ')) else {
                continue;
            };
            let (Ok(o), Ok(l)) = (o.parse::<i64>(), l.parse::<i64>()) else {
                continue;
            };
            unsafe { posix_fadvise(file.as_raw_fd(), o, l, POSIX_FADV_WILLNEED) };
            bytes += l as u64;
        }
        super::prof::mark(&format!(
            "prefetch: {} MB requested in {:.1} ms",
            bytes >> 20,
            (super::prof::now_ns() - t0) as f64 / 1e6
        ));
    });
}

/// At the first frame of a launch with no list yet: record what is resident.
pub fn record() {
    let Some(Some(path)) = LIST.get().cloned() else {
        return;
    };
    if std::path::Path::new(&path).exists()
        || !RECORDING.swap(false, std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    let mut opened = std::mem::take(&mut *OPENED.lock().unwrap());
    opened.sort();
    opened.dedup();
    let regions: Vec<(u64, u64, String, u64)> = {
        let space = super::mem::SPACE.lock().unwrap();
        space
            .regions
            .iter()
            .filter_map(|(a, r)| {
                let p = r.path.as_ref()?;
                p.starts_with('/')
                    .then(|| (*a, r.len, p.clone(), r.file_off))
            })
            .collect()
    };
    super::thread::spawn_host("prefetch-record", move || {
        let page = 4096u64;
        let Ok(pagemap) = std::fs::File::open("/proc/self/pagemap") else {
            return;
        };
        let mut by_file: std::collections::BTreeMap<String, Vec<(u64, u64)>> = Default::default();
        for (addr, len, file, off) in regions {
            let n = len.div_ceil(page) as usize;
            let mut raw = vec![0u8; n * 8];
            if pagemap.read_exact_at(&mut raw, addr / page * 8).is_err() {
                continue;
            }
            // bit 63 of each entry: the page is present in this process
            let vec: Vec<u8> = raw
                .as_chunks::<8>()
                .0
                .iter()
                .map(|e| (u64::from_le_bytes(*e) >> 63) as u8)
                .collect();
            let ranges = by_file.entry(file).or_default();
            let mut i = 0;
            while i < n {
                if vec[i] & 1 == 0 {
                    i += 1;
                    continue;
                }
                let s = i;
                while i < n && vec[i] & 1 != 0 {
                    i += 1;
                }
                ranges.push((off + s as u64 * page, (i - s) as u64 * page));
            }
        }
        let mut out = String::new();
        let mut total = 0u64;
        for p in &opened {
            out.push_str(&format!("open {p}\n"));
        }
        for (file, mut ranges) in by_file {
            ranges.sort();
            let mut merged: Vec<(u64, u64)> = vec![];
            for (o, l) in ranges {
                match merged.last_mut() {
                    Some(last) if o <= last.0 + last.1 + GAP => {
                        last.1 = last.1.max(o + l - last.0);
                    }
                    _ => merged.push((o, l)),
                }
            }
            if merged.is_empty() {
                continue;
            }
            out.push_str(&format!("file {file}\n"));
            for (o, l) in merged {
                total += l;
                out.push_str(&format!("{o} {l}\n"));
            }
        }
        let tmp = format!("{path}.{}", unsafe { sys::getpid() });
        if std::fs::write(&tmp, out).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
        super::prof::mark(&format!(
            "prefetch: recorded {} MB of mappings and {} opened files",
            total >> 20,
            opened.len()
        ));
    });
}
