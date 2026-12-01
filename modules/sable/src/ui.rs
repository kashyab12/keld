//! Host services for Sable's fixed UI profile: launch information, presenting a
//! guest-rendered BGRA8 frame and delivering one external input event.
//!
//! The guest produces every pixel. The host only copies presented bytes out
//! unchanged and parses strict input; it never creates or alters pixel values.
use crate::Result;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Fixed profile: 390x844 points at scale 1, BGRA8, tightly packed rows.
pub const WIDTH: u64 = 390;
pub const HEIGHT: u64 = 844;
pub const STRIDE: u64 = WIDTH * 4;

pub const LAUNCH_INFO: u32 = 0xd400_0001 | (0x5b50 << 5);
pub const PRESENT: u32 = 0xd400_0001 | (0x5b51 << 5);
pub const WAIT_EVENT: u32 = 0xd400_0001 | (0x5b52 << 5);
pub fn is_service(word: u32) -> bool {
    matches!(word, LAUNCH_INFO | PRESENT | WAIT_EVENT)
}

/// Export addresses of the checked `svc; ret` stubs in the UIKit provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub launch_info: u64,
    pub present: u64,
    pub wait_event: u64,
}
impl Runtime {
    pub(crate) fn origin(&self, pc: u64, word: u32) -> bool {
        matches!((word, pc), (LAUNCH_INFO, p) if p == self.launch_info)
            || matches!((word, pc), (PRESENT, p) if p == self.present)
            || matches!((word, pc), (WAIT_EVENT, p) if p == self.wait_event)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    TouchBegan { x: f64, y: f64 },
    TouchEnded { x: f64, y: f64 },
    Quit,
}
impl Event {
    /// The fixed 32-byte guest record: kind, sequence, x, y, reserved.
    pub fn record(&self, sequence: u32) -> [u8; 32] {
        let (kind, x, y) = match *self {
            Event::TouchBegan { x, y } => (1u32, x, y),
            Event::TouchEnded { x, y } => (2, x, y),
            Event::Quit => (3, 0.0, 0.0),
        };
        let mut out = [0u8; 32];
        out[..4].copy_from_slice(&kind.to_le_bytes());
        out[4..8].copy_from_slice(&sequence.to_le_bytes());
        out[8..16].copy_from_slice(&x.to_bits().to_le_bytes());
        out[16..24].copy_from_slice(&y.to_bits().to_le_bytes());
        out
    }
    pub fn kind(&self) -> u64 {
        match self {
            Event::TouchBegan { .. } => 1,
            Event::TouchEnded { .. } => 2,
            Event::Quit => 3,
        }
    }
}

/// What the engine needs from the embedding process.
pub trait Host {
    /// UISceneDelegateClassName from the app's scene manifest.
    fn scene_delegate(&mut self) -> Result<String>;
    /// Called with exactly HEIGHT * STRIDE guest bytes.
    fn present(&mut self, pixels: &[u8]) -> Result<()>;
    fn wait_event(&mut self) -> Result<Event>;
}

/// Strict JSON-lines event: `{"type":"touch","phase":"began"|"ended","x":N,"y":N}`
/// or `{"type":"quit"}`. Keys may appear in any order; nothing else is accepted.
pub fn parse_event(line: &str) -> Result<Event> {
    parse_event_within(line, WIDTH as f64, HEIGHT as f64)
}

/// `parse_event` with coordinates bounded by a `width` x `height` (points) screen.
pub fn parse_event_within(line: &str, width: f64, height: f64) -> Result<Event> {
    let bad = || format!("malformed input event: {line:?}");
    let body = line
        .trim_end_matches(['\r', '\n'])
        .strip_prefix('{')
        .and_then(|b| b.strip_suffix('}'))
        .ok_or_else(bad)?;
    if line.len() > 256 || body.contains(['{', '}', '[', ']', '\\']) {
        return Err(bad());
    }
    let mut fields = std::collections::BTreeMap::new();
    for pair in body.split(',') {
        let (key, value) = pair.split_once(':').ok_or_else(bad)?;
        let key = key
            .trim()
            .strip_prefix('"')
            .and_then(|k| k.strip_suffix('"'))
            .ok_or_else(bad)?;
        if fields.insert(key, value.trim()).is_some() {
            return Err(bad());
        }
    }
    fn string(v: &str) -> Option<&str> {
        v.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .filter(|s| !s.contains('"'))
    }
    let number = |v: &str, limit: f64| -> Option<f64> {
        if v.is_empty()
            || !v
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'e' | b'E' | b'+'))
        {
            return None;
        }
        v.parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0 && *n < limit)
    };
    match fields.get("type").and_then(|v| string(v)) {
        Some("quit") if fields.len() == 1 => Ok(Event::Quit),
        Some("touch") if fields.len() == 4 => {
            let x = fields
                .get("x")
                .and_then(|v| number(v, width))
                .ok_or_else(bad)?;
            let y = fields
                .get("y")
                .and_then(|v| number(v, height))
                .ok_or_else(bad)?;
            match fields.get("phase").and_then(|v| string(v)) {
                Some("began") => Ok(Event::TouchBegan { x, y }),
                Some("ended") => Ok(Event::TouchEnded { x, y }),
                _ => Err(bad()),
            }
        }
        _ => Err(bad()),
    }
}

/// Bounded binary-plist reader for exactly one path:
/// UIApplicationSceneManifest.UISceneConfigurations.UIWindowSceneSessionRoleApplication[0]
/// .UISceneDelegateClassName. It understands dicts, arrays, ASCII strings and bools.
pub fn scene_delegate_from_bplist(data: &[u8]) -> Result<String> {
    let bad = |why: &str| format!("invalid Info.plist: {why}");
    if data.len() > 64 * 1024 || data.len() < 40 || &data[..8] != b"bplist00" {
        return Err(bad("not a bounded bplist00"));
    }
    let trailer = &data[data.len() - 32..];
    let offset_size = trailer[6] as usize;
    let ref_size = trailer[7] as usize;
    let be = |bytes: &[u8]| bytes.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b));
    let objects = be(&trailer[8..16]) as usize;
    let top = be(&trailer[16..24]) as usize;
    let table = be(&trailer[24..32]) as usize;
    if !(1..=8).contains(&offset_size)
        || !(1..=8).contains(&ref_size)
        || objects == 0
        || objects > 4096
        || top >= objects
        || table
            .checked_add(objects * offset_size)
            .is_none_or(|end| end > data.len() - 32)
    {
        return Err(bad("trailer"));
    }
    let offset = |n: usize| -> Result<usize> {
        let at = table + n * offset_size;
        let o = be(&data[at..at + offset_size]) as usize;
        if o < 8 || o >= table {
            return Err(bad("object offset"));
        }
        Ok(o)
    };
    // (marker, count, payload start) with the extended count form.
    let header = |n: usize| -> Result<(u8, usize, usize)> {
        if n >= objects {
            return Err(bad("object reference"));
        }
        let o = offset(n)?;
        let marker = data[o];
        let mut count = (marker & 15) as usize;
        let mut start = o + 1;
        if count == 15 && matches!(marker >> 4, 0x5 | 0xa | 0xd) {
            let int = *data.get(start).ok_or_else(|| bad("count"))?;
            let width = 1usize << (int & 15);
            if int >> 4 != 1 || width > 8 || start + 1 + width > table {
                return Err(bad("count"));
            }
            count = be(&data[start + 1..start + 1 + width]) as usize;
            start += 1 + width;
        }
        if count > 4096 {
            return Err(bad("count"));
        }
        Ok((marker, count, start))
    };
    let reference = |at: usize| -> Result<usize> {
        if at + ref_size > table {
            return Err(bad("reference"));
        }
        Ok(be(&data[at..at + ref_size]) as usize)
    };
    let ascii = |n: usize| -> Result<String> {
        let (marker, count, start) = header(n)?;
        if marker >> 4 != 0x5 || start + count > table || count > 255 {
            return Err(bad("expected an ASCII string"));
        }
        let bytes = &data[start..start + count];
        if !bytes.iter().all(|b| (0x20..0x7f).contains(b)) {
            return Err(bad("non-ASCII string"));
        }
        Ok(String::from_utf8(bytes.to_vec()).unwrap())
    };
    let lookup = |dict: usize, key: &str| -> Result<usize> {
        let (marker, count, start) = header(dict)?;
        if marker >> 4 != 0xd {
            return Err(bad("expected a dictionary"));
        }
        for i in 0..count {
            if ascii(reference(start + i * ref_size)?).ok().as_deref() == Some(key) {
                return reference(start + (count + i) * ref_size);
            }
        }
        Err(bad(&format!("missing key {key}")))
    };
    let manifest = lookup(top, "UIApplicationSceneManifest")?;
    let configurations = lookup(manifest, "UISceneConfigurations")?;
    let role = lookup(configurations, "UIWindowSceneSessionRoleApplication")?;
    let (marker, count, start) = header(role)?;
    if marker >> 4 != 0xa || count == 0 {
        return Err(bad("expected a non-empty scene configuration array"));
    }
    let name = ascii(lookup(reference(start)?, "UISceneDelegateClassName")?)?;
    if name.is_empty()
        || name.len() > 63
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(bad("UISceneDelegateClassName is not a class identifier"));
    }
    Ok(name)
}

/// SHA-256 (FIPS 180-4), used to fingerprint presented frames.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes(word.try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// CLI host: scene name from a binary Info.plist, frames written as
/// `frames/NNNN.rgba` then `NNNN.sha256` (the sha file appears last, so a
/// watcher never sees a partial frame), and events read from `input`.
pub struct FileHost {
    pub scene: String,
    pub frames: PathBuf,
    pub input: Box<dyn BufRead>,
    pub presented: u32,
    pub events: Vec<String>,
    /// When set, frames go to a shared-memory ring instead of files.
    pub ring: Option<FrameRing>,
}

#[derive(Clone, Copy)]
struct DirtyRect {
    x0: u64,
    x1: u64,
    y0: u64,
    y1: u64,
}

impl DirtyRect {
    fn area(self) -> u64 {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }

    fn union_bounds(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            x1: self.x1.max(other.x1),
            y0: self.y0.min(other.y0),
            y1: self.y1.max(other.y1),
        }
    }
}

/// Shared-memory frame ring for drivers that map the frames directly.
///
/// File layout (little endian): a 4096-byte header, then `slots` frames of
/// HEIGHT * STRIDE bytes. Header: b"SABLRING", u32 version (1), width, height,
/// stride, slots; at offset 64 + 8 * k, u64 number of the frame now in slot k.
/// Frame n goes to slot (n - 1) % slots. Zero marks a slot being written.
/// After copying the pixels, the writer publishes n and writes one line
/// "n slot [sha256]\n" on the notify pipe. A reader checks for the same
/// nonzero frame number before and after copying.
/// The SHA-256 is computed only for every `sha_every`-th frame (0: never).
/// At offset 1024 + 8 * k, u32 width and u32 height of the frame in slot k
/// (0: the header's): a rotated screen swaps them, with the same slot size,
/// and the header's width, height and stride follow the newest frame. At
/// 1536 + 4 * k, u32 orientation of the frame in slot k (0 or 1 portrait,
/// 3 landscape_left, 4 landscape_right: the device turned left or right, the
/// app upright in the frame).
pub struct FrameRing {
    pub file: std::fs::File,
    pub notify: std::fs::File,
    pub slots: u32,
    pub sha_every: u32,
    pub width: u64,
    pub height: u64,
    /// Damage since the next slot was last published.
    recent: std::collections::VecDeque<DirtyRect>,
    last_published: Option<u32>,
    /// The orientation recorded with each frame (see the layout above).
    pub orientation: u32,
    /// The whole file mapped shared (address, length), so frames are copied
    /// into it with memcpy. With pwrite the kernel's user copy and per-page
    /// locking were 15% of a busy host's CPU at 48 animating apps. 0 if the
    /// mapping failed: then pwrite.
    map: (usize, usize),
}
pub const RING_HEADER: u64 = 4096;

#[cfg(unix)]
unsafe extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        off: i64,
    ) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
}

impl Drop for FrameRing {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.map.0 != 0 {
            unsafe { munmap(self.map.0 as *mut std::ffi::c_void, self.map.1) };
        }
    }
}

impl FrameRing {
    /// Copy `bytes` to file offset `at`: into the mapping, else with pwrite.
    fn put(&self, at: u64, bytes: &[u8]) -> Result<()> {
        if self.map.0 != 0 && at as usize + bytes.len() <= self.map.1 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (self.map.0 + at as usize) as *mut u8,
                    bytes.len(),
                )
            };
            return Ok(());
        }
        std::os::unix::fs::FileExt::write_all_at(&self.file, bytes, at).map_err(|e| e.to_string())
    }
    /// Publish slot `slot`'s frame number, after its pixels.
    fn put_seq(&self, slot: u32, n: u32) -> Result<()> {
        let at = 64 + 8 * slot as usize;
        if self.map.0 != 0 {
            let p = (self.map.0 + at) as *const std::sync::atomic::AtomicU64;
            unsafe { (*p).store(n as u64, std::sync::atomic::Ordering::Release) };
            return Ok(());
        }
        self.put(at as u64, &(n as u64).to_le_bytes())
    }
    pub fn create(path: &str, notify: std::fs::File, slots: u32, sha_every: u32) -> Result<Self> {
        Self::create_sized(path, notify, slots, sha_every, WIDTH, HEIGHT)
    }
    /// A ring for frames of `width` x `height` BGRA8 pixels (stride = width * 4).
    pub fn create_sized(
        path: &str,
        notify: std::fs::File,
        slots: u32,
        sha_every: u32,
        width: u64,
        height: u64,
    ) -> Result<Self> {
        if !(1..=64).contains(&slots) {
            return Err("frame ring slots must be 1..64".into());
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        file.set_len(RING_HEADER + slots as u64 * width * 4 * height)
            .map_err(|e| e.to_string())?;
        let mut header = b"SABLRING".to_vec();
        for v in [1, width as u32, height as u32, width as u32 * 4, slots] {
            header.extend_from_slice(&v.to_le_bytes());
        }
        std::os::unix::fs::FileExt::write_all_at(&file, &header, 0).map_err(|e| e.to_string())?;
        let len = (RING_HEADER + slots as u64 * width * 4 * height) as usize;
        #[cfg(unix)]
        let map = {
            use std::os::fd::AsRawFd;
            // PROT_READ | PROT_WRITE, MAP_SHARED
            let p = unsafe { mmap(std::ptr::null_mut(), len, 3, 1, file.as_raw_fd(), 0) };
            if p as isize == -1 {
                (0, 0)
            } else {
                (p as usize, len)
            }
        };
        #[cfg(not(unix))]
        let map = (0, 0);
        Ok(Self {
            file,
            notify,
            slots,
            sha_every,
            width,
            height,
            recent: std::collections::VecDeque::new(),
            last_published: None,
            orientation: 1,
            map,
        })
    }
    /// Frames from now on are `width` x `height`, the same number of pixels
    /// (the screen rotated). The next `slots` frames are written whole.
    pub fn resize(&mut self, width: u64, height: u64) -> Result<()> {
        if width * height != self.width * self.height {
            return Err(format!(
                "frame size {width}x{height} does not fit the ring's {}x{} slots",
                self.width, self.height
            ));
        }
        let mut h = Vec::new();
        for v in [width as u32, height as u32, width as u32 * 4] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        self.put(12, &h)?;
        self.width = width;
        self.height = height;
        self.last_published = None;
        Ok(())
    }
    fn slot_size(&self, slot: u32) -> Result<()> {
        let mut b = (self.width as u32).to_le_bytes().to_vec();
        b.extend_from_slice(&(self.height as u32).to_le_bytes());
        self.put(1024 + 8 * slot as u64, &b)?;
        self.put(1536 + 4 * slot as u64, &self.orientation.to_le_bytes())
    }
    /// Publish frame `n` (1-based) of which only rows [y0, y1) changed since
    /// frame n-1 (see `present_rect`).
    pub fn present_rows(&mut self, n: u32, frame: &[u8], y0: u64, y1: u64) -> Result<()> {
        self.present_rect(n, frame, 0, self.width, y0, y1)
    }
    /// Publish frame `n` (1-based) of which only the pixels in columns
    /// [x0, x1) of rows [y0, y1) changed since frame n-1. `frame` is the
    /// whole current frame (width * 4 * height bytes). The slot was last
    /// written `slots` frames ago, so every rectangle changed since then is
    /// rewritten; the rest of the slot is already current.
    /// Copying only the changed columns matters: an animation's dirty
    /// rectangle is often a small part of its rows (196 of 1206 pixels for
    /// the compositor test), and whole rows were 17% of a busy host's CPU.
    pub fn present_rect(
        &mut self,
        n: u32,
        frame: &[u8],
        x0: u64,
        x1: u64,
        y0: u64,
        y1: u64,
    ) -> Result<()> {
        if n == 0 || frame.len() as u64 != self.width * 4 * self.height {
            return Err("invalid frame number or pixel buffer size".into());
        }
        // Damage is relative to the preceding frame. After a gap or a failed
        // write, seed the history with full damage until every slot is current.
        let full = DirtyRect {
            x0: 0,
            x1: self.width,
            y0: 0,
            y1: self.height,
        };
        let rect = if self.last_published.take() == Some(n - 1) {
            DirtyRect {
                x0: x0.min(x1).min(self.width),
                x1: x1.min(self.width),
                y0: y0.min(y1).min(self.height),
                y1: y1.min(self.height),
            }
        } else {
            self.recent.clear();
            full
        };
        if self.recent.len() == self.slots as usize {
            self.recent.pop_front();
        }
        self.recent.push_back(rect);
        let slot = (n - 1) % self.slots;
        let base = RING_HEADER + slot as u64 * self.width * 4 * self.height;
        // A reader can still be copying the old frame. Invalidate its tag
        // before changing pixels, including when this copy takes several rows.
        self.put_seq(slot, 0)?;
        std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        let rects = self.recent.iter().copied().filter(|r| r.area() != 0);
        if let Some(bounds) = rects.clone().reduce(DirtyRect::union_bounds) {
            // Nearby animation frames overlap. Distant updates (e.g. a tap)
            // can leave a large gap. Choose the smaller amount to copy.
            if bounds.area() <= rects.clone().map(DirtyRect::area).sum::<u64>() {
                self.copy_rect(base, frame, bounds)?;
            } else {
                for r in rects {
                    self.copy_rect(base, frame, r)?;
                }
            }
        }
        self.slot_size(slot)?;
        self.put_seq(slot, n)?;
        self.last_published = Some(n);
        let mut line = format!("{n} {slot}");
        if self.sha_every != 0 && n.is_multiple_of(self.sha_every) {
            line = format!("{line} {}", hex(&sha256(frame)));
        }
        line.push('\n');
        self.notify
            .write_all(line.as_bytes())
            .map_err(|e| e.to_string())
    }

    fn copy_rect(&self, base: u64, frame: &[u8], r: DirtyRect) -> Result<()> {
        let stride = self.width * 4;
        if r.x0 == 0 && r.x1 == self.width {
            let start = (r.y0 * stride) as usize;
            let end = (r.y1 * stride) as usize;
            return self.put(base + start as u64, &frame[start..end]);
        }
        for y in r.y0..r.y1 {
            let start = (y * stride + r.x0 * 4) as usize;
            let end = (y * stride + r.x1 * 4) as usize;
            self.put(base + start as u64, &frame[start..end])?;
        }
        Ok(())
    }

    /// Publish frame `n` (1-based); `pixels` is exactly width * 4 * height bytes.
    pub fn present(&mut self, n: u32, pixels: &[u8]) -> Result<()> {
        self.present_rect(n, pixels, 0, self.width, 0, self.height)
    }
}
impl Host for FileHost {
    fn scene_delegate(&mut self) -> Result<String> {
        Ok(self.scene.clone())
    }
    fn present(&mut self, pixels: &[u8]) -> Result<()> {
        if let Some(ring) = &mut self.ring {
            // The ring has no file names, so no 4-digit cap; u32 frame numbers.
            self.presented = self
                .presented
                .checked_add(1)
                .ok_or("frame count overflow")?;
            return ring.present(self.presented, pixels);
        }
        if self.presented >= 9999 {
            return Err("frame count cap reached".into());
        }
        self.presented += 1;
        let stem = self.frames.join(format!("{:04}", self.presented));
        let digest = hex(&sha256(pixels));
        std::fs::write(stem.with_extension("rgba"), pixels).map_err(|e| e.to_string())?;
        let partial = stem.with_extension("sha256.partial");
        std::fs::write(&partial, format!("{digest}\n")).map_err(|e| e.to_string())?;
        std::fs::rename(&partial, stem.with_extension("sha256")).map_err(|e| e.to_string())?;
        Ok(())
    }
    fn wait_event(&mut self) -> Result<Event> {
        let mut line = String::new();
        let mut input: &mut dyn BufRead = &mut *self.input;
        if std::io::Read::take(&mut input, 257)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Err("input closed before quit".into());
        }
        let event = parse_event(&line)?;
        self.events.push(format!(
            "{{\"seq\":{},\"next_frame\":{},\"event\":{}}}",
            self.events.len() + 1,
            self.presented + 1,
            line.trim_end()
        ));
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.frames.join("events.jsonl"))
            .map_err(|e| e.to_string())?;
        writeln!(log, "{}", self.events.last().unwrap()).map_err(|e| e.to_string())?;
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn frame_ring_layout_and_hash_on_request() {
        let dir = std::env::temp_dir().join(format!("sable-ring-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ring, notify) = (dir.join("ring"), dir.join("notify"));
        let file = std::fs::File::create(&notify).unwrap();
        let mut r = FrameRing::create(ring.to_str().unwrap(), file, 2, 2).unwrap();
        let frame = |b: u8| vec![b; (STRIDE * HEIGHT) as usize];
        for (n, b) in [(1, 7u8), (2, 8), (3, 9)] {
            r.present(n, &frame(b)).unwrap();
        }
        let data = std::fs::read(&ring).unwrap();
        assert_eq!(&data[..8], b"SABLRING");
        assert_eq!(data.len() as u64, RING_HEADER + 2 * STRIDE * HEIGHT);
        let slot = |k: usize| u64::from_le_bytes(data[64 + 8 * k..72 + 8 * k].try_into().unwrap());
        assert_eq!((slot(0), slot(1)), (3, 2));
        let at = |k: u64| (RING_HEADER + k * STRIDE * HEIGHT) as usize;
        assert!(data[at(0)..at(1)].iter().all(|&b| b == 9));
        assert!(data[at(1)..].iter().all(|&b| b == 8));
        let lines = std::fs::read_to_string(&notify).unwrap();
        let want = format!("1 0\n2 1 {}\n3 0\n", hex(&sha256(&frame(8))));
        assert_eq!(lines, want);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn partial_updates_leave_each_published_slot_with_a_complete_frame() {
        use std::os::unix::fs::FileExt;

        let dir = std::env::temp_dir().join(format!("sable-ring-damage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ring");
        let (w, h) = (12, 8);
        for slots in [1, 2, 4] {
            let notify = std::fs::File::create(dir.join("notify")).unwrap();
            let mut ring =
                FrameRing::create_sized(path.to_str().unwrap(), notify, slots, 0, w, h).unwrap();
            let mut frame = vec![1; (w * h * 4) as usize];
            for (i, (x0, x1, y0, y1)) in [
                (0, w, 0, h),
                (1, 4, 2, 6),
                (2, 5, 2, 6),
                (3, 6, 2, 6),
                (4, 7, 2, 6),
                (5, 8, 2, 6),
                (10, 18, 7, 12),
                (0, 2, 0, 1),
                (4, 4, 2, 6),
                (0, w, 0, h),
                (1, 3, 2, 5),
                (2, 4, 3, 6),
                (11, 12, 7, 8),
                (20, 24, 2, 5),
            ]
            .into_iter()
            .enumerate()
            {
                let n = i as u32 + 1 + u32::from(i >= 10);
                if i == 10 {
                    frame.fill(90);
                }
                for y in y0..y1.min(h) {
                    for x in x0..x1.min(w) {
                        let at = ((y * w + x) * 4) as usize;
                        frame[at..at + 4].fill(n as u8);
                    }
                }
                if (x0, x1, y0, y1) == (0, w, 0, h) {
                    ring.present(n, &frame).unwrap();
                } else {
                    ring.present_rect(n, &frame, x0, x1, y0, y1).unwrap();
                }
                let slot = (n - 1) % slots;
                let offset = RING_HEADER + u64::from(slot) * frame.len() as u64;
                let mut published = vec![0; frame.len()];
                ring.file.read_exact_at(&mut published, offset).unwrap();
                assert_eq!(published, frame, "frame {n} in a {slots}-slot ring");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn frame_ring_resizes_for_rotation() {
        let dir = std::env::temp_dir().join(format!("sable-ring-rot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ring, notify) = (dir.join("ring"), dir.join("notify"));
        let file = std::fs::File::create(&notify).unwrap();
        let mut r = FrameRing::create_sized(ring.to_str().unwrap(), file, 2, 0, 4, 6).unwrap();
        r.present_rows(1, &[1; 4 * 6 * 4], 0, 6).unwrap();
        assert!(r.resize(5, 5).is_err());
        r.resize(6, 4).unwrap();
        r.orientation = 3;
        // a partial dirty region right after a rotation still writes whole frames
        r.present_rows(2, &[2; 6 * 4 * 4], 0, 1).unwrap();
        r.present_rows(3, &[3; 6 * 4 * 4], 0, 1).unwrap();
        let data = std::fs::read(&ring).unwrap();
        let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        assert_eq!((word(12), word(16), word(20)), (6, 4, 24));
        assert_eq!((word(1024), word(1028)), (6, 4)); // slot 0: frame 3
        assert_eq!((word(1032), word(1036)), (6, 4)); // slot 1: frame 2
        assert_eq!((word(1536), word(1540)), (3, 3));
        let at = RING_HEADER as usize;
        assert!(data[at..at + 96].iter().all(|&b| b == 3));
        assert!(data[at + 96..at + 192].iter().all(|&b| b == 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn events_are_strict() {
        assert_eq!(
            parse_event(r#"{"type":"touch","phase":"began","x":12.5,"y":3}"#).unwrap(),
            Event::TouchBegan { x: 12.5, y: 3.0 }
        );
        assert_eq!(parse_event("{\"type\":\"quit\"}\n").unwrap(), Event::Quit);
        for bad in [
            "",
            "{}",
            r#"{"type":"quit","x":1}"#,
            r#"{"type":"touch","phase":"began","x":390,"y":3}"#,
            r#"{"type":"touch","phase":"began","x":-1,"y":3}"#,
            r#"{"type":"touch","phase":"began","x":"1","y":3}"#,
            r#"{"type":"touch","phase":"moved","x":1,"y":3}"#,
            r#"{"type":"touch","phase":"began","x":NaN,"y":3}"#,
            r#"{"type":"touch","phase":"began","x":1,"x":2,"y":3}"#,
            r#"{"type":"touch","phase":"began","x":1e999,"y":3}"#,
            r#"{"type":"quit"} trailing"#,
            r#"{"type":"touch","phase":"began","x":[1],"y":3}"#,
        ] {
            assert!(parse_event(bad).is_err(), "{bad}");
        }
    }
}
