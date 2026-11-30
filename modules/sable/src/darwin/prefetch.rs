//! Cold-start prefetch of the runtime's files.
//!
//! With the page cache cold, a launch faults in the shared cache and the
//! runtime's other files one page at a time, each a disk round trip (about
//! 4 s for SandboxDemo on EBS; it touches about 500 MB). The first launch of
//! an app records which file ranges it had touched by its first frame (the
//! pages present in its own page tables, from /proc/self/pagemap, over
//! Sable's file mappings: not mincore, which would also count what other
//! processes left in the page cache) in `SABLE_SIM_CACHE`; later
//! launches read those ranges from 8 host threads as soon as they start, so
//! the reads go out in parallel while dyld_sim is still starting.
//!
//! The files the launch opened (plists, bundle Info.plists, fonts) are
//! recorded too (their first 2 MB).
//!
//! Keyed by the runtime root, its build and the executable. Nothing is
//! recorded without SABLE_SIM_CACHE; SABLE_SIM_PREFETCH=0 turns it off.

use super::sys;
use std::os::unix::fs::FileExt;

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
/// Prefetch threads still running.
static RUNNING: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static DONE_CV: std::sync::Condvar = std::sync::Condvar::new();

static STOP_SAMPLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Wait for the prefetch threads (a zygote template forks with one thread).
pub fn wait() {
    STOP_SAMPLING.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut g = RUNNING.lock().unwrap();
    while *g > 0 {
        g = DONE_CV.wait(g).unwrap();
    }
}

unsafe extern "C" {
    fn malloc_trim(pad: usize) -> i32;
    fn fork() -> i32;
    fn mincore(addr: *mut std::ffi::c_void, len: usize, vec: *mut u8) -> i32;
}

/// Page-cache residency (one byte per 4 KiB page) of a file range.
fn resident_pages(f: &std::fs::File, off: u64, len: u64) -> Option<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let start = off & !4095;
    let maplen = (off + len - start) as usize;
    let p = unsafe {
        sys::mmap(
            std::ptr::null_mut(),
            maplen,
            sys::PROT_READ,
            sys::MAP_SHARED,
            f.as_raw_fd(),
            start as i64,
        )
    };
    if p == sys::MAP_FAILED {
        return None;
    }
    let mut v = vec![0u8; maplen.div_ceil(4096)];
    let r = unsafe { mincore(p, maplen, v.as_mut_ptr()) };
    unsafe { sys::munmap(p, maplen) };
    // index 0 is the page holding `off`
    (r == 0).then_some(v)
}
/// While recording (no list yet): files opened under the runtime root.
static RECORDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Directories the launch looked something up in (stat, access, open, found
/// or not): a cold lookup reads the directory and inode blocks from disk,
/// one at a time; later launches read them first, from 8 threads.
static DIRS: std::sync::Mutex<Option<std::collections::BTreeSet<String>>> =
    std::sync::Mutex::new(None);

/// A lookup of an absolute path by the guest, while recording.
pub fn note_lookup(path: u64) {
    if !RECORDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let p = super::read_cstr(path);
    if let Some((dir, _)) = p.rsplit_once('/')
        && dir.starts_with('/')
    {
        DIRS.lock()
            .unwrap()
            .get_or_insert_with(Default::default)
            .insert(dir.to_string());
    }
}

/// A successful open by the guest (absolute paths only, recorded while no
/// list exists yet).
pub fn note_open(path: u64) {
    if !RECORDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let p = super::read_cstr(path);
    if p.starts_with('/') {
        if let Some((dir, _)) = p.rsplit_once('/')
            && dir.starts_with('/')
        {
            DIRS.lock()
                .unwrap()
                .get_or_insert_with(Default::default)
                .insert(dir.to_string());
        }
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
        // dyld's own order: what it has touched every 25 ms until it is about
        // to run initializers, so later launches read in that order
        *RUNNING.lock().unwrap() += 1;
        super::thread::spawn_host("prefetch-sample", || {
            while !STOP_SAMPLING.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(25));
                if STOP_SAMPLING.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let s = scan();
                PHASES.lock().unwrap().push(s);
            }
            let mut g = RUNNING.lock().unwrap();
            *g -= 1;
            DONE_CV.notify_all();
        });
        return;
    };
    // every recorded range, mapped files and opened files alike, read with
    // pread from 8 threads: the page cache keeps what they read. Parallel
    // reads go at the disk's rate (416 MB in 0.29 s on EBS gp3 against
    // 2.1 s from one thread, and POSIX_FADV_WILLNEED was no faster than one).
    let mut jobs: Vec<(std::sync::Arc<str>, u64, u64)> = vec![];
    let mut cur: Option<std::sync::Arc<str>> = None;
    // jobs before the first phase after 0: what dyld itself touches
    let mut phase0 = None;
    for line in text.lines() {
        if line.starts_with("phase ") && line != "phase 0" && phase0.is_none() {
            phase0 = Some(jobs.len());
        }
        if let Some(f) = line.strip_prefix("file ") {
            cur = Some(f.into());
        } else if let Some(d) = line.strip_prefix("dir ") {
            jobs.push((d.into(), u64::MAX, 0));
        } else if let Some(f) = line.strip_prefix("open ") {
            jobs.push((f.into(), 0, 2 << 20));
        } else if let (Some(f), Some((o, l))) = (&cur, line.split_once(' ')) {
            if let (Ok(o), Ok(l)) = (o.parse(), l.parse()) {
                jobs.push((f.clone(), o, l));
            }
        }
    }
    // A warm page cache (the first recorded mapping ranges resident; with
    // them, the directories and files) means there is nothing to read.
    let warm = jobs
        .iter()
        .filter(|(_, off, _)| *off != u64::MAX)
        .filter(|(p, _, _)| !text.contains(&format!("open {p}\n")))
        .take(8)
        .all(|(p, off, len)| {
            std::fs::File::open(&**p)
                .ok()
                .and_then(|f| resident_pages(&f, *off, (*len).min(1 << 20)))
                .is_some_and(|r| r.iter().all(|b| b & 1 != 0))
        });
    if warm {
        // nothing to read: checking every range would only cost CPU, and
        // with many launches at once it adds up
        super::prof::mark("prefetch: page cache warm, nothing to read");
        return;
    }
    let phase0 = phase0.unwrap_or(jobs.len());
    let jobs = std::sync::Arc::new(jobs);
    let p0_done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let t0 = super::prof::now_ns();
    let env_n = |k: &str, d: usize| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let threads = env_n("SABLE_SIM_PREFETCH_THREADS", 8).max(1);
    let chunk = env_n("SABLE_SIM_PREFETCH_CHUNK_KB", 256).max(16) << 10;
    // A zygote template must fork with one thread: there the reads run in a
    // helper process instead (the page cache they fill is the same).
    let helper = super::zygote::serving() && unsafe { fork() } == 0;
    if super::zygote::serving() && !helper {
        return;
    }
    *RUNNING.lock().unwrap() = threads;
    for _ in 0..threads {
        let (jobs, next, done, bytes) = (jobs.clone(), next.clone(), done.clone(), bytes.clone());
        let p0_done = p0_done.clone();
        super::thread::spawn_host("prefetch", move || {
            // the buffer from mmap, not this short-lived thread's own malloc arena
            let raw = unsafe {
                sys::mmap(
                    std::ptr::null_mut(),
                    chunk,
                    sys::PROT_READ | sys::PROT_WRITE,
                    sys::MAP_PRIVATE | sys::MAP_ANON,
                    -1,
                    0,
                )
            };
            if raw == sys::MAP_FAILED {
                let mut g = RUNNING.lock().unwrap();
                *g -= 1;
                DONE_CV.notify_all();
                return;
            }
            let buf: &mut [u8] = unsafe { std::slice::from_raw_parts_mut(raw as *mut u8, chunk) };
            let mut open: Option<(std::sync::Arc<str>, std::fs::File)> = None;
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((path, off, len)) = jobs.get(i) else {
                    break;
                };
                if *off == u64::MAX {
                    // a directory: its blocks, and the inodes of its entries
                    if let Ok(rd) = std::fs::read_dir(&**path) {
                        for e in rd.flatten() {
                            let _ = e.metadata();
                        }
                    }
                    if i < phase0 {
                        p0_done.fetch_add(1, std::sync::atomic::Ordering::Release);
                    }
                    continue;
                }
                if open.as_ref().is_none_or(|(p, _)| p != path) {
                    open = std::fs::File::open(&**path).ok().map(|f| (path.clone(), f));
                }
                let Some((_, f)) = &open else {
                    if i < phase0 {
                        p0_done.fetch_add(1, std::sync::atomic::Ordering::Release);
                    }
                    continue;
                };
                // skip what is already in the page cache (a warm launch reads
                // nothing): residency of the range through a temporary mapping
                let resident = resident_pages(f, *off, *len);
                let mut at = *off;
                while at < off + len {
                    let n = ((off + len - at) as usize).min(buf.len());
                    if let Some(r) = &resident {
                        let (p0, p1) = (
                            ((at - off) / 4096) as usize,
                            ((at - off + n as u64).div_ceil(4096)) as usize,
                        );
                        if r[p0..p1.min(r.len())].iter().all(|&b| b & 1 != 0) {
                            at += n as u64;
                            continue;
                        }
                    }
                    match f.read_at(&mut buf[..n], at) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => {
                            at += k as u64;
                            bytes.fetch_add(k as u64, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                if i < phase0 {
                    p0_done.fetch_add(1, std::sync::atomic::Ordering::Release);
                }
            }
            unsafe { sys::munmap(raw, chunk) };
            let last = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 == threads;
            {
                let mut g = RUNNING.lock().unwrap();
                *g -= 1;
                DONE_CV.notify_all();
            }
            if last {
                unsafe { malloc_trim(0) };
                super::prof::mark(&format!(
                    "prefetch: read {} MB in {:.1} ms",
                    bytes.load(std::sync::atomic::Ordering::Relaxed) >> 20,
                    (super::prof::now_ns() - t0) as f64 / 1e6
                ));
            }
        });
    }
    if helper {
        let mut g = RUNNING.lock().unwrap();
        while *g > 0 {
            g = DONE_CV.wait(g).unwrap();
        }
        unsafe { sys::_exit(0) };
    }
    // SABLE_SIM_PREFETCH_WAIT=1: dyld starts once its own phase is read
    if std::env::var("SABLE_SIM_PREFETCH_WAIT").as_deref() == Ok("1") {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while p0_done.load(std::sync::atomic::Ordering::Acquire) < phase0
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_micros(500));
        }
        super::prof::mark("prefetch: dyld's phase read");
    }
}

/// At the first frame of a launch with no list yet: record what is resident.
/// In a zygote template, before it serves: snapshots taken while it built
/// the rewrite index (it read the whole cache text) are useless; drop them
/// here, once, rather than have every child carry them.
pub fn before_fork() {
    if super::mem::SCANNED.load(std::sync::atomic::Ordering::Relaxed) {
        RECORDING.store(false, std::sync::atomic::Ordering::Relaxed);
        PHASES.lock().unwrap().clear();
        DIRS.lock().unwrap().take();
        OPENED.lock().unwrap().clear();
    }
}

/// In a zygote child: a template made while the list did not exist yet was
/// recording; once the list exists (the first child wrote it), later children
/// must not record. The inherited snapshots are left alone, not freed:
/// freeing them would make their pages this child's own and take time.
pub fn after_fork() {
    if let Some(Some(path)) = LIST.get()
        && std::path::Path::new(path).exists()
        && RECORDING.swap(false, std::sync::atomic::Ordering::Relaxed)
    {
        std::mem::forget(std::mem::take(&mut *PHASES.lock().unwrap()));
        std::mem::forget(DIRS.lock().unwrap().take());
        std::mem::forget(std::mem::take(&mut *OPENED.lock().unwrap()));
    }
}

/// File pages present in this process now: file -> page indices (4 KiB).
fn scan() -> std::collections::BTreeMap<String, std::collections::BTreeSet<u64>> {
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
    let page = 4096u64;
    let mut by_file: std::collections::BTreeMap<String, std::collections::BTreeSet<u64>> =
        Default::default();
    let Ok(pagemap) = std::fs::File::open("/proc/self/pagemap") else {
        return by_file;
    };
    for (addr, len, file, off) in regions {
        let n = len.div_ceil(page) as usize;
        let mut raw = vec![0u8; n * 8];
        if pagemap.read_exact_at(&mut raw, addr / page * 8).is_err() {
            continue;
        }
        // bit 63 of each entry: the page is present in this process
        let set = by_file.entry(file).or_default();
        for (i, e) in raw.as_chunks::<8>().0.iter().enumerate() {
            if u64::from_le_bytes(*e) >> 63 != 0 {
                set.insert(off / page + i as u64);
            }
        }
    }
    by_file
}

/// Snapshots taken so far while recording (one per launch phase).
static PHASES: std::sync::Mutex<
    Vec<std::collections::BTreeMap<String, std::collections::BTreeSet<u64>>>,
> = std::sync::Mutex::new(Vec::new());

/// While recording: what this launch has touched by now (dyld about to run
/// initializers, then main). Later launches read earlier phases first, so
/// dyld's own pages do not wait behind pages only the first frame needs.
pub fn checkpoint() {
    if RECORDING.load(std::sync::atomic::Ordering::Relaxed) {
        if !STOP_SAMPLING.swap(true, std::sync::atomic::Ordering::Relaxed) {
            // the sampler covers dyld; let it finish its last scan first
            let mut g = RUNNING.lock().unwrap();
            while *g > 0 {
                g = DONE_CV.wait(g).unwrap();
            }
        }
        let s = scan();
        PHASES.lock().unwrap().push(s);
    }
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
    if super::mem::SCANNED.load(std::sync::atomic::Ordering::Relaxed) {
        // this launch read the whole cache text to build the rewrite index:
        // what it touched says nothing about a launch; the next one records
        return;
    }
    let mut opened = std::mem::take(&mut *OPENED.lock().unwrap());
    opened.sort();
    opened.dedup();
    let dirs = DIRS.lock().unwrap().take().unwrap_or_default();
    let mut phases = std::mem::take(&mut *PHASES.lock().unwrap());
    phases.push(scan());
    super::thread::spawn_host("prefetch-record", move || {
        let page = 4096u64;
        let mut out = String::new();
        let mut total = 0u64;
        for d in &dirs {
            out.push_str(&format!("dir {d}\n"));
        }
        for p in &opened {
            out.push_str(&format!("open {p}\n"));
        }
        let gap = std::env::var("SABLE_SIM_PREFETCH_GAP_KB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(GAP, |k| k << 10);
        let mut seen: std::collections::BTreeMap<String, std::collections::BTreeSet<u64>> =
            Default::default();
        for (k, snap) in phases.into_iter().enumerate() {
            out.push_str(&format!("phase {k}\n"));
            for (file, pages) in snap {
                let before = seen.entry(file.clone()).or_default();
                let new: Vec<u64> = pages
                    .iter()
                    .copied()
                    .filter(|p| !before.contains(p))
                    .collect();
                before.extend(new.iter().copied());
                let mut merged: Vec<(u64, u64)> = vec![];
                for p in new {
                    let (o, l) = (p * page, page);
                    match merged.last_mut() {
                        Some(last) if o <= last.0 + last.1 + gap => {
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
        }
        let tmp = format!("{path}.{}", unsafe { sys::getpid() });
        if std::fs::write(&tmp, out).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
        drop(seen);
        unsafe { malloc_trim(0) };
        super::prof::mark(&format!(
            "prefetch: recorded {} MB of mappings, {} opened files and {} directories",
            total >> 20,
            opened.len(),
            dirs.len()
        ));
    });
}
