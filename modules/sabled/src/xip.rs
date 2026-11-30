//! Expand an Xcode `.xip` without `xip`, `xar` or `pbzx`: a xar container
//! whose `Content` member is a pbzx stream (XZ chunks) of a cpio (odc)
//! archive. Sable reads the xar table of contents and the pbzx framing itself,
//! decodes XZ chunks in parallel with the `xz` tool, and parses the cpio stream
//! as it arrives, writing only the paths `select` keeps. Importing a runtime
//! or SDK therefore writes gigabytes, not the ~40 GB of a whole Xcode.
//!
//! Apple's signature on the .xip is not verified here. Download Xcode from
//! Apple. The archive is still treated as untrusted: names may not escape the
//! destination, nothing is written through a symlink the archive created, and
//! files are created exclusively.
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

const XZ_MAGIC: &[u8] = b"\xfd7zXZ\0";
const MAX_TOC: u64 = 64 << 20;
const MAX_CHUNK: u64 = 256 << 20;

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub entries: u64,
    pub written_files: u64,
    pub written_bytes: u64,
    pub skipped: u64,
}

fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes(b[..8].try_into().unwrap())
}

/// The xar TOC (XML) and where the heap starts.
pub fn read_toc(f: &mut File) -> Result<(String, u64), String> {
    let mut h = [0u8; 28];
    f.read_exact(&mut h)
        .map_err(|_| "not a xar/.xip archive (too short)")?;
    if &h[..4] != b"xar!" {
        return Err("not a xar/.xip archive (bad magic)".into());
    }
    let header = u16::from_be_bytes([h[4], h[5]]) as u64;
    let toc_c = be64(&h[8..16]);
    let toc_u = be64(&h[16..24]);
    if header < 28 || toc_c > MAX_TOC || toc_u > MAX_TOC {
        return Err("xar header is out of range".into());
    }
    f.seek(SeekFrom::Start(header)).map_err(|e| e.to_string())?;
    let mut z = vec![0u8; toc_c as usize];
    f.read_exact(&mut z).map_err(|_| "xar TOC truncated")?;
    if z.len() < 6 {
        return Err("xar TOC truncated".into());
    }
    let xml =
        crate::codec::inflate(&z[2..], toc_u as usize).map_err(|e| format!("xar TOC: {e}"))?;
    Ok((String::from_utf8_lossy(&xml).into_owned(), header + toc_c))
}

fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let a = s.find(&open)? + open.len();
    let b = s[a..].find(&format!("</{name}>"))? + a;
    Some(&s[a..b])
}

/// (offset, length, encoding) of the top-level member `name`.
pub fn member(toc: &str, name: &str) -> Result<(u64, u64, String), String> {
    for chunk in toc.split("<file ").skip(1) {
        let chunk = chunk.split("<file ").next().unwrap_or(chunk);
        if tag(chunk, "name").map(str::trim) != Some(name) {
            continue;
        }
        let data = tag(chunk, "data").ok_or_else(|| format!("xar member {name} has no data"))?;
        let num = |t: &str| -> Result<u64, String> {
            tag(data, t)
                .and_then(|v| v.trim().parse().ok())
                .ok_or_else(|| format!("xar member {name}: bad <{t}>"))
        };
        let encoding = data
            .split("<encoding style=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap_or("application/octet-stream")
            .to_string();
        return Ok((num("offset")?, num("length")?, encoding));
    }
    Err(format!(
        "the archive has no {name} member (is this an Xcode .xip?)"
    ))
}

pub fn xz_available() -> bool {
    Command::new("xz")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn unxz(chunk: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("xz")
        .args(["-dc", "--single-stream"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("running xz: {e} (install xz-utils / brew install xz)"))?;
    let mut stdin = child.stdin.take().unwrap();
    let data = chunk.to_vec();
    let feeder = std::thread::spawn(move || stdin.write_all(&data));
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = feeder.join();
    if !out.status.success() {
        return Err(format!(
            "xz failed on a chunk: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// Streaming cpio (odc, "070707") extractor.
struct Cpio<'a> {
    dest: &'a Path,
    select: &'a dyn Fn(&str) -> Option<PathBuf>,
    pending: Vec<u8>,
    state: State,
    links: Vec<PathBuf>,
    inodes: HashMap<(u64, u64), PathBuf>,
    stats: Stats,
    done: bool,
}
enum State {
    Header,
    Name {
        namesize: usize,
        filesize: u64,
        mode: u32,
        key: (u64, u64),
        nlink: u64,
    },
    Data {
        left: u64,
        out: Option<File>,
        link: Option<(PathBuf, Vec<u8>)>,
    },
}

fn octal(b: &[u8]) -> Result<u64, String> {
    let s = std::str::from_utf8(b).map_err(|_| "cpio header is not ASCII")?;
    u64::from_str_radix(s, 8).map_err(|_| format!("cpio header field {s:?} is not octal"))
}

impl Cpio<'_> {
    fn feed(&mut self, mut data: &[u8]) -> Result<(), String> {
        while !data.is_empty() && !self.done {
            match &mut self.state {
                State::Header => {
                    let need = 76 - self.pending.len();
                    let take = need.min(data.len());
                    self.pending.extend_from_slice(&data[..take]);
                    data = &data[take..];
                    if self.pending.len() < 76 {
                        continue;
                    }
                    let h = std::mem::take(&mut self.pending);
                    if &h[..6] != b"070707" {
                        return Err("unsupported cpio format (expected odc 070707)".into());
                    }
                    let namesize = octal(&h[59..65])? as usize;
                    let filesize = octal(&h[65..76])?;
                    if namesize == 0 || namesize > 4096 {
                        return Err("cpio name size out of range".into());
                    }
                    self.state = State::Name {
                        namesize,
                        filesize,
                        mode: octal(&h[18..24])? as u32,
                        key: (octal(&h[6..12])?, octal(&h[12..18])?),
                        nlink: octal(&h[42..48])?,
                    };
                }
                State::Name {
                    namesize,
                    filesize,
                    mode,
                    key,
                    nlink,
                } => {
                    let need = *namesize - self.pending.len();
                    let take = need.min(data.len());
                    self.pending.extend_from_slice(&data[..take]);
                    data = &data[take..];
                    if self.pending.len() < *namesize {
                        continue;
                    }
                    let mut name = std::mem::take(&mut self.pending);
                    name.pop(); // NUL
                    let name = String::from_utf8_lossy(&name).into_owned();
                    let (filesize, mode, key, nlink) = (*filesize, *mode, *key, *nlink);
                    if name == "TRAILER!!!" {
                        self.done = true;
                        return Ok(());
                    }
                    self.stats.entries += 1;
                    self.state = self.begin(&name, filesize, mode, key, nlink)?;
                }
                State::Data { left, out, link } => {
                    let take = (*left).min(data.len() as u64) as usize;
                    if let Some(f) = out {
                        f.write_all(&data[..take]).map_err(|e| e.to_string())?;
                        self.stats.written_bytes += take as u64;
                    }
                    if let Some((_, target)) = link {
                        target.extend_from_slice(&data[..take]);
                    }
                    *left -= take as u64;
                    data = &data[take..];
                    if *left == 0 {
                        if let Some((path, target)) = link.take() {
                            let t = String::from_utf8_lossy(&target).into_owned();
                            std::os::unix::fs::symlink(&t, &path)
                                .map_err(|e| format!("{}: {e}", path.display()))?;
                        }
                        self.state = State::Header;
                    }
                }
            }
        }
        Ok(())
    }

    fn begin(
        &mut self,
        name: &str,
        size: u64,
        mode: u32,
        key: (u64, u64),
        nlink: u64,
    ) -> Result<State, String> {
        let skip = State::Data {
            left: size,
            out: None,
            link: None,
        };
        let clean = name.trim_start_matches("./");
        if clean.is_empty() || clean == "." {
            return Ok(skip);
        }
        if Path::new(clean)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
            || clean.starts_with('/')
        {
            return Err(format!("archive entry {name:?} escapes the destination"));
        }
        let Some(rel) = (self.select)(clean) else {
            self.stats.skipped += 1;
            return Ok(skip);
        };
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!(
                "selected path {} escapes the destination",
                rel.display()
            ));
        }
        if self.links.iter().any(|l| rel.starts_with(l)) {
            return Err(format!(
                "archive entry {name} is inside a symlink it created"
            ));
        }
        let path = self.dest.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        match mode & 0o170000 {
            0o040000 => {
                std::fs::create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(skip)
            }
            0o120000 => {
                if size > 4096 {
                    return Err(format!("symlink {name} target too long"));
                }
                self.links.push(rel);
                Ok(State::Data {
                    left: size,
                    out: None,
                    link: Some((path, Vec::new())),
                })
            }
            0o100000 => {
                if size == 0
                    && nlink > 1
                    && let Some(first) = self.inodes.get(&key)
                {
                    std::fs::hard_link(first, &path)
                        .or_else(|_| std::fs::copy(first, &path).map(|_| ()))
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    return Ok(skip);
                }
                use std::os::unix::fs::OpenOptionsExt;
                let f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(if mode & 0o111 != 0 { 0o755 } else { 0o644 })
                    .open(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                if nlink > 1 {
                    self.inodes.insert(key, path);
                }
                self.stats.written_files += 1;
                Ok(State::Data {
                    left: size,
                    out: Some(f),
                    link: None,
                })
            }
            _ => Ok(skip), // devices, fifos: never written
        }
    }
}

/// Expand `xip` into `dest`, keeping archive paths `select` maps to a
/// relative output path. `progress` gets (compressed bytes read, total).
pub fn expand(
    xip: &Path,
    dest: &Path,
    select: &dyn Fn(&str) -> Option<PathBuf>,
    progress: &dyn Fn(u64, u64),
) -> Result<Stats, String> {
    if !xz_available() {
        return Err("expanding a .xip needs the xz tool: install xz-utils (Debian/Ubuntu: apt install xz-utils; macOS: brew install xz)".into());
    }
    let mut f = File::open(xip).map_err(|e| format!("{}: {e}", xip.display()))?;
    let (toc, heap) = read_toc(&mut f)?;
    let (offset, length, encoding) = member(&toc, "Content")?;
    if encoding != "application/octet-stream" {
        return Err(format!(
            "the .xip Content uses encoding {encoding}, which Sable does not read"
        ));
    }
    f.seek(SeekFrom::Start(heap + offset))
        .map_err(|e| e.to_string())?;
    let mut r = BufReader::with_capacity(1 << 20, f.take(length));
    let mut head = [0u8; 12];
    r.read_exact(&mut head)
        .map_err(|_| "Content is truncated")?;
    if &head[..4] != b"pbzx" {
        return Err("the .xip Content is not a pbzx stream".into());
    }
    let mut flags = be64(&head[4..12]);
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut cpio = Cpio {
        dest,
        select,
        pending: Vec::new(),
        state: State::Header,
        links: Vec::new(),
        inodes: HashMap::new(),
        stats: Stats::default(),
        done: false,
    };
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16);
    let mut read = 12u64;
    while flags & (1 << 24) != 0 && !cpio.done && read < length {
        // Read a batch of chunks, decode them in parallel, feed in order.
        let mut batch: Vec<Vec<u8>> = Vec::new();
        while batch.len() < workers && flags & (1 << 24) != 0 && read < length {
            let mut h = [0u8; 16];
            r.read_exact(&mut h)
                .map_err(|_| "pbzx chunk header truncated")?;
            flags = be64(&h[..8]);
            let len = be64(&h[8..16]);
            if len > MAX_CHUNK {
                return Err("pbzx chunk is too large".into());
            }
            let mut chunk = vec![0u8; len as usize];
            r.read_exact(&mut chunk)
                .map_err(|_| "pbzx chunk truncated")?;
            read += 16 + len;
            batch.push(chunk);
        }
        let decoded: Vec<Result<Vec<u8>, String>> = std::thread::scope(|s| {
            let handles: Vec<_> = batch
                .iter()
                .map(|c| {
                    s.spawn(move || {
                        if c.starts_with(XZ_MAGIC) {
                            unxz(c)
                        } else {
                            Ok(c.clone())
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err("xz worker panicked".into()))
                })
                .collect()
        });
        for d in decoded {
            cpio.feed(&d?)?;
        }
        progress(read, length);
    }
    if !cpio.done {
        return Err("the .xip ended before the cpio trailer".into());
    }
    Ok(cpio.stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn odc(name: &str, mode: u32, data: &[u8]) -> Vec<u8> {
        let mut h = format!(
            "070707{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{:06o}{:011o}",
            0,
            1,
            mode,
            0,
            0,
            1,
            0,
            0,
            name.len() + 1,
            data.len()
        )
        .into_bytes();
        h.extend(name.as_bytes());
        h.push(0);
        h.extend(data);
        h
    }

    #[test]
    fn cpio_stream_keeps_selected_paths_and_refuses_escapes() {
        let dir = std::env::temp_dir().join(format!("sable-cpio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut a = Vec::new();
        a.extend(odc("./Xcode.app/Contents/keep/file", 0o100644, b"hello"));
        a.extend(odc("./Xcode.app/Contents/keep/link", 0o120777, b"file"));
        a.extend(odc(
            "./Xcode.app/Contents/other/big",
            0o100644,
            &[7u8; 1000],
        ));
        a.extend(odc("TRAILER!!!", 0, b""));
        let select = |p: &str| {
            p.strip_prefix("Xcode.app/Contents/keep/")
                .map(PathBuf::from)
        };
        let mut c = Cpio {
            dest: &dir,
            select: &select,
            pending: vec![],
            state: State::Header,
            links: vec![],
            inodes: HashMap::new(),
            stats: Stats::default(),
            done: false,
        };
        // Feed in awkward slices to exercise state across chunk boundaries.
        for part in a.chunks(7) {
            c.feed(part).unwrap();
        }
        assert!(c.done);
        assert_eq!(std::fs::read(dir.join("file")).unwrap(), b"hello");
        assert_eq!(
            std::fs::read_link(dir.join("link")).unwrap(),
            Path::new("file")
        );
        assert!(!dir.join("big").exists());
        assert_eq!(c.stats.skipped, 1);
        let evil = odc("../escape", 0o100644, b"x");
        let all = |p: &str| Some(PathBuf::from(p));
        let mut c = Cpio {
            dest: &dir,
            select: &all,
            pending: vec![],
            state: State::Header,
            links: vec![],
            inodes: HashMap::new(),
            stats: Stats::default(),
            done: false,
        };
        assert!(c.feed(&evil).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
