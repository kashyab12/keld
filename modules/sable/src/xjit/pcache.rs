//! Persistent translation cache (docs/xjit.md section 6, phase 1).
//!
//! Every translated block is appended to a journal in the cache directory;
//! a later process (or a fork) looks a block up there before translating:
//! the stored translation is used only where guest memory still holds every
//! word it was made from (`Block::check`), then copied into the code cache and
//! relocated like a fresh one. The directory is per translator build, CPU
//! features and options (the fingerprint), so a stored block always matches
//! the code generator that would run now.
//!
//! Journals are append-only, one per process (`PID-NANOS.blk`), written as
//! translation happens (a launch killed at its first frame keeps what it
//! made). Each journal has a sidecar index (`.idx`: pc, offset, length per
//! record) so opening the cache does not read the journals; an index entry
//! past the journal's end (a torn write) is ignored.
use super::translate::{Block, Target};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

unsafe extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        off: i64,
    ) -> *mut std::ffi::c_void;
}

/// A journal mapped read-only for the process's life (shared page cache,
/// read lazily).
fn map_file(p: &Path) -> Option<&'static [u8]> {
    use std::os::unix::io::AsRawFd;
    let f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len() as usize;
    if len == 0 {
        return None;
    }
    // SAFETY: a private read-only mapping of a file we opened; it is never
    // unmapped, so the slice stays valid. Journals are append-only, so the
    // mapped bytes do not change.
    unsafe {
        let ptr = mmap(std::ptr::null_mut(), len, 1, 2, f.as_raw_fd(), 0);
        if ptr as isize == -1 {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr as *const u8, len))
    }
}

pub struct PCache {
    dir: PathBuf,
    files: Vec<&'static [u8]>,
    /// Guest PC -> (file, record offset) of each stored block for it.
    index: HashMap<u64, Vec<(u32, usize, usize)>>,
    journal: Option<(std::fs::File, std::fs::File)>,
    buf: Vec<u8>,
    idx: Vec<u8>,
    /// Bytes of this process's journal already on disk.
    written: u64,
    pending: usize,
    pub loaded: u64,
    pub stored: u64,
}

/// FNV-1a over bytes.
pub fn fnv(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed ^ 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

struct Rd<'a> {
    b: &'a [u8],
    at: usize,
}
impl Rd<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.at..self.at + n)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn vec_u32(&mut self) -> Option<Vec<usize>> {
        let n = self.u32()? as usize;
        (0..n).map(|_| self.u32().map(|v| v as usize)).collect()
    }
}

/// Record format version (part of the cache fingerprint).
pub const FORMAT: u8 = 2;

fn pcs_of(ranges: &[(u64, usize)]) -> impl Iterator<Item = u64> + '_ {
    ranges
        .iter()
        .flat_map(|&(r, n)| (0..n as u64).map(move |k| r + 4 * k))
}

/// Guest PCs are not stored per instruction: pc_map and the checked words
/// follow the block's ranges in order (one entry per guest word).
fn encode(pc: u64, b: &Block) -> Option<Vec<u8>> {
    let n = b.guest_len;
    let pcs: Vec<u64> = pcs_of(&b.ranges).collect();
    if pcs.len() != n
        || b.pc_map.len() != n
        || b.check.len() < n
        || b.pc_map.iter().zip(&pcs).any(|(e, &p)| e.1 != p)
        || b.check.iter().zip(&pcs).any(|(c, &p)| c.0 != p)
    {
        return None; // not the shape this format describes: don't store it
    }
    let mut o = Vec::with_capacity(b.code.len() + 64 + 12 * n);
    let u32s = |o: &mut Vec<u8>, v: &[usize]| {
        o.extend((v.len() as u32).to_le_bytes());
        for &x in v {
            o.extend((x as u32).to_le_bytes());
        }
    };
    o.extend(pc.to_le_bytes());
    o.extend((b.code.len() as u32).to_le_bytes());
    o.extend(&b.code);
    o.extend((b.abs_jumps.len() as u32).to_le_bytes());
    for (f, t) in &b.abs_jumps {
        o.extend((*f as u32).to_le_bytes());
        o.push(matches!(t, Target::Entry) as u8);
    }
    u32s(&mut o, &b.self_addrs);
    u32s(&mut o, &b.helper_sites);
    o.extend((n as u32).to_le_bytes());
    o.extend((b.ranges.len() as u32).to_le_bytes());
    for &(r, k) in &b.ranges {
        o.extend(r.to_le_bytes());
        o.extend((k as u32).to_le_bytes());
    }
    o.push(b.reads_flags as u8);
    for &(h, _, v) in &b.pc_map {
        o.extend(h.to_le_bytes());
        o.extend(v.to_le_bytes());
    }
    o.extend(b.local);
    o.extend((b.dead_off as u32).to_le_bytes());
    for &(_, w) in &b.check[..n] {
        o.extend(w.to_le_bytes());
    }
    let peek = &b.check[n..];
    o.extend((peek.len() as u32).to_le_bytes());
    for &(p, w) in peek {
        o.extend(p.to_le_bytes());
        o.extend(w.to_le_bytes());
    }
    Some(o)
}

fn decode(rec: &[u8]) -> Option<(u64, Block)> {
    let mut r = Rd { b: rec, at: 0 };
    let pc = r.u64()?;
    let len = r.u32()? as usize;
    let code = r.take(len)?.to_vec();
    let na = r.u32()? as usize;
    let mut abs_jumps = Vec::with_capacity(na);
    for _ in 0..na {
        let f = r.u32()? as usize;
        abs_jumps.push((
            f,
            if r.u8()? == 1 {
                Target::Entry
            } else {
                Target::Exit
            },
        ));
    }
    let self_addrs = r.vec_u32()?;
    let helper_sites = r.vec_u32()?;
    let n = r.u32()? as usize;
    let nr = r.u32()? as usize;
    let mut ranges = Vec::with_capacity(nr);
    for _ in 0..nr {
        ranges.push((r.u64()?, r.u32()? as usize));
    }
    let reads_flags = r.u8()? != 0;
    let pcs: Vec<u64> = pcs_of(&ranges).collect();
    if pcs.len() != n {
        return None;
    }
    let mut pc_map = Vec::with_capacity(n);
    for &p in &pcs {
        pc_map.push((r.u32()?, p, r.u32()?));
    }
    let local: [u8; 32] = r.take(32)?.try_into().ok()?;
    let dead_off = r.u32()? as usize;
    let mut check = Vec::with_capacity(n + 4);
    for &p in &pcs {
        check.push((p, r.u32()?));
    }
    let np = r.u32()? as usize;
    for _ in 0..np {
        check.push((r.u64()?, r.u32()?));
    }
    Some((
        pc,
        Block {
            code,
            abs_jumps,
            self_addrs,
            guest_len: n,
            ranges,
            reads_flags,
            pc_map,
            local,
            helper_sites,
            check,
            dead_off,
        },
    ))
}

impl PCache {
    /// Open (creating) `dir` and index every journal in it.
    pub fn open(dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut files = Vec::new();
        let mut index: HashMap<u64, Vec<(u32, usize, usize)>> = HashMap::new();
        let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "blk"))
            .collect();
        names.sort();
        for p in names {
            // The sidecar index lists (pc, offset, length) of each record, so
            // opening reads 20 bytes per block, not the journal itself.
            let Ok(idx) = std::fs::read(p.with_extension("idx")) else {
                continue;
            };
            let Some(data) = map_file(&p) else {
                continue;
            };
            let fi = files.len() as u32;
            for e in idx.chunks_exact(20) {
                let pc = u64::from_le_bytes(e[0..8].try_into().unwrap());
                let off = u64::from_le_bytes(e[8..16].try_into().unwrap()) as usize;
                let len = u32::from_le_bytes(e[16..20].try_into().unwrap()) as usize;
                if off + len <= data.len() {
                    index.entry(pc).or_default().push((fi, off, len));
                }
            }
            files.push(data);
        }
        Ok(PCache {
            dir: dir.to_path_buf(),
            files,
            index,
            journal: None,
            buf: Vec::new(),
            idx: Vec::new(),
            written: 0,
            pending: 0,
            loaded: 0,
            stored: 0,
        })
    }

    /// A stored translation of the block at `pc` that matches guest memory.
    pub fn lookup(&mut self, pc: u64, mem_base: u64) -> Option<Block> {
        let cands = self.index.get(&pc)?;
        for &(fi, off, len) in cands {
            let data = self.files[fi as usize];
            let Some((_, b)) = decode(&data[off..off + len]) else {
                continue;
            };
            // In order from the block's first word: the same words, and the
            // same pages, the translator itself read to make it.
            let same = b.check.iter().all(|&(p, w)| {
                // SAFETY: as in translate(): guest code at these PCs was
                // readable when the block was made from it, in this order.
                unsafe { ((mem_base.wrapping_add(p)) as *const u32).read_unaligned() == w }
            });
            if same {
                self.loaded += 1;
                return Some(b);
            }
        }
        None
    }

    /// Append a freshly translated block to this process's journal.
    pub fn record(&mut self, pc: u64, b: &Block) {
        let Some(rec) = encode(pc, b) else {
            return;
        };
        let off = self.written + self.buf.len() as u64;
        self.idx.extend(pc.to_le_bytes());
        self.idx.extend(off.to_le_bytes());
        self.idx.extend((rec.len() as u32).to_le_bytes());
        self.buf.extend(rec);
        self.pending += 1;
        self.stored += 1;
        if self.pending >= 64 || self.buf.len() >= 256 << 10 {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        if self.journal.is_none() {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let path = self.dir.join(format!("{}-{nanos}.blk", std::process::id()));
            let open = |p: &Path| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .ok()
            };
            self.journal = open(&path).zip(open(&path.with_extension("idx")));
        }
        // records first, then their index entries: an entry never points
        // past what is on disk
        if let Some((blk, idx)) = self.journal.as_mut()
            && blk.write_all(&self.buf).is_ok()
        {
            self.written += self.buf.len() as u64;
            let _ = idx.write_all(&self.idx);
        }
        self.buf.clear();
        self.idx.clear();
        self.pending = 0;
    }

    /// In a forked child: write to a journal of its own.
    pub fn after_fork(&mut self) {
        self.journal = None;
        self.written = 0;
        self.idx.clear();
        self.buf.clear();
        self.pending = 0;
    }
}
