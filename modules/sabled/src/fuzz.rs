//! A deterministic mutational fuzzer for every parser that sees untrusted
//! input. No external crates (cargo-fuzz needs nightly and libFuzzer), so it
//! is a small loop: seed corpus, byte-level mutations, and a cheap feedback
//! signal (an input that produces a new kind of outcome joins the corpus).
//! Each target also checks invariants (round trips, extraction staying inside
//! its directory). Panics and slow inputs are failures.
//!
//!   cargo run --release -p sabled --example fuzz -- all --seconds 60
//!   CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true ...   (also catch integer overflow)
//!
//! `tests` runs every target briefly with a fixed seed.
use crate::json::Json;
use std::collections::BTreeSet;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const TARGETS: &[&str] = &[
    "json",
    "plist",
    "inflate",
    "zip",
    "http",
    "websocket",
    "mcp",
    "base64",
    "percent",
    "png",
    "jpeg",
    "names",
];

/// A slow input: anything taking longer than this is reported.
pub const SLOW: Duration = Duration::from_secs(2);

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
}

const INTERESTING: &[u64] = &[
    0,
    1,
    2,
    0x7f,
    0x80,
    0xff,
    0x100,
    0x7fff,
    0x8000,
    0xffff,
    0x1_0000,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    u64::MAX,
    126,
    127,
    65535,
    1 << 20,
];

pub fn mutate(rng: &mut Rng, input: &[u8], other: &[u8]) -> Vec<u8> {
    let mut d = input.to_vec();
    for _ in 0..1 + rng.below(4) {
        let len = d.len();
        match rng.below(11) {
            0 if len > 0 => {
                let i = rng.below(len);
                d[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                d[i] = rng.next_u64() as u8;
            }
            2 => {
                let i = rng.below(len + 1);
                let n = 1 + rng.below(16);
                let bytes: Vec<u8> = (0..n).map(|_| rng.next_u64() as u8).collect();
                d.splice(i..i, bytes);
            }
            3 if len > 0 => {
                let i = rng.below(len);
                let n = 1 + rng.below((len - i).min(64));
                d.drain(i..i + n);
            }
            4 if len > 0 => {
                let i = rng.below(len);
                let n = 1 + rng.below((len - i).min(256));
                let chunk = d[i..i + n].to_vec();
                let at = rng.below(d.len() + 1);
                d.splice(at..at, chunk);
            }
            5 if len >= 2 => {
                let i = rng.below(len - 1);
                let v = INTERESTING[rng.below(INTERESTING.len())] as u16;
                let b = if rng.below(2) == 0 {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                };
                d[i..i + 2].copy_from_slice(&b);
            }
            6 if len >= 4 => {
                let i = rng.below(len - 3);
                let v = INTERESTING[rng.below(INTERESTING.len())] as u32;
                let b = if rng.below(2) == 0 {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                };
                d[i..i + 4].copy_from_slice(&b);
            }
            7 if len >= 8 => {
                let i = rng.below(len - 7);
                let v = INTERESTING[rng.below(INTERESTING.len())];
                let b = if rng.below(2) == 0 {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                };
                d[i..i + 8].copy_from_slice(&b);
            }
            8 if len > 0 => d.truncate(rng.below(len)),
            9 if !other.is_empty() => {
                let i = rng.below(d.len() + 1);
                let j = rng.below(other.len());
                let n = 1 + rng.below((other.len() - j).min(512));
                d.splice(i..i, other[j..j + n].iter().copied());
            }
            _ if len > 0 => {
                let i = rng.below(len);
                let digits = b"0123456789{}[]\":,-.eE\\/\r\n";
                d[i] = digits[rng.below(digits.len())];
            }
            _ => d.push(rng.next_u64() as u8),
        }
    }
    d.truncate(1 << 20);
    d
}

// ------------------------------------------------------------------ seeds

/// A minimal zip writer for seeds: (name, data, unix mode, deflate?).
pub fn make_zip(entries: &[(&str, &[u8], u32, bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for (name, data, mode, deflate) in entries {
        let packed = if *deflate {
            crate::codec::deflate(data)
        } else {
            data.to_vec()
        };
        let method: u16 = if *deflate { 8 } else { 0 };
        let crc = crate::codec::crc32(data);
        let local = out.len() as u32;
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend([20, 0, 0, 0]);
        out.extend(method.to_le_bytes());
        out.extend([0, 0, 0, 0]);
        out.extend(crc.to_le_bytes());
        out.extend((packed.len() as u32).to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(name.as_bytes());
        out.extend(&packed);
        cd.extend(0x0201_4b50u32.to_le_bytes());
        cd.extend([20, 3, 20, 0, 0, 0]);
        cd.extend(method.to_le_bytes());
        cd.extend([0, 0, 0, 0]);
        cd.extend(crc.to_le_bytes());
        cd.extend((packed.len() as u32).to_le_bytes());
        cd.extend((data.len() as u32).to_le_bytes());
        cd.extend((name.len() as u16).to_le_bytes());
        cd.extend([0, 0, 0, 0, 0, 0, 0, 0]);
        cd.extend((mode << 16).to_le_bytes());
        cd.extend(local.to_le_bytes());
        cd.extend(name.as_bytes());
    }
    let cd_at = out.len() as u32;
    out.extend(&cd);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0, 0, 0, 0]);
    let n = entries.len() as u16;
    out.extend(n.to_le_bytes());
    out.extend(n.to_le_bytes());
    out.extend((cd.len() as u32).to_le_bytes());
    out.extend(cd_at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = crate::ws::frame(opcode, payload);
    // Re-encode as a masked client frame.
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    f[1] |= 0x80;
    let header = f.len() - payload.len();
    let mut out = f[..header].to_vec();
    out.extend(mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

pub fn seeds(target: &str) -> Vec<Vec<u8>> {
    let plist_xml = br#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "x"><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.sable.A &amp; B</string><key>CFBundleExecutable</key><string>A</string><key>N</key><array><integer>-5</integer><real>1.5</real><true/><false/><data>AAEC</data><date>2026-01-01T00:00:00Z</date><dict/><array/><string/></array></dict></plist>"#;
    let info = Json::obj()
        .set("CFBundleIdentifier", "dev.sable.FirstFrame")
        .set("CFBundleExecutable", "FirstFrame")
        .set("n", 3)
        .set("r", 2.5)
        .set("u", "héllo")
        .set("a", vec![Json::Bool(true), Json::Null, Json::obj()]);
    match target {
        "json" => vec![
            br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tap","arguments":{"x":10.5,"y":-1e3}}}"#.to_vec(),
            br#"[1,2.5e-3,"\u00e9\ud83d\ude00\n",true,false,null,{"a":[]}]"#.to_vec(),
            b"\"\\\\\\/\\b\\f\\n\\r\\t\"".to_vec(),
        ],
        "plist" => vec![
            plist_xml.to_vec(),
            crate::plist::write_binary(&info),
            include_bytes!("../../sable/fixtures/apps/FirstFrame/Info.bplist").to_vec(),
        ],
        "inflate" => vec![
            crate::codec::deflate(b"hello hello hello hello sable sable sable"),
            crate::codec::deflate(&[0u8; 5000]),
            vec![0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o'],
        ],
        "zip" => vec![
            make_zip(&[
                ("A.app/", b"", 0o40755, false),
                ("A.app/Info.plist", plist_xml, 0o100644, true),
                ("A.app/A", b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01rest", 0o100755, false),
                ("A.app/link", b"Info.plist", 0o120777, false),
            ]),
            make_zip(&[("../evil", b"x", 0o100644, false)]),
            make_zip(&[("l", b"/etc", 0o120777, false), ("l/passwd", b"x", 0o100644, false)]),
            make_zip(&[("big", &[0u8; 100_000], 0o100644, true)]),
        ],
        "http" => vec![
            b"GET /v1/devices/phone-1/screenshot?format=png&x=%41+b HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer abc\r\n\r\n".to_vec(),
            b"POST /v1/devices/x/tap HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"x\":1,\"y\":2}\n".to_vec(),
            b"POST /mcp HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(),
        ],
        "websocket" => {
            let mut two = ws_frame(1, br#"{"type":"tap","x":1,"y":2}"#);
            two.extend(ws_frame(9, b"ping"));
            two.extend(ws_frame(8, b""));
            vec![two, ws_frame(2, &[7u8; 300]), ws_frame(1, &[b'a'; 70_000])]
        }
        "mcp" => vec![
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#.to_vec(),
            br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.to_vec(),
            br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tap","arguments":{"x":1,"y":2,"phone":"p"}}}"#.to_vec(),
            br#"[{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_phones"}},{"jsonrpc":"2.0","method":"notifications/initialized"}]"#.to_vec(),
            br#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"start_phone","arguments":{"phone":"fz","runtime":"sable-profile","engine":"interp"}}}"#.to_vec(),
            br#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"install_app","arguments":{"path":"/nonexistent/A.app"}}}"#.to_vec(),
        ],
        "canary" => vec![br#"{"a":[1,{"b":[2]}]}"#.to_vec()],
        "base64" => vec![b"TWFu".to_vec(), b"TWE=\n".to_vec(), b"////+++=".to_vec()],
        "percent" => vec![b"a%20b+c%2F%zz%".to_vec(), b"%E2%82%AC".to_vec()],
        "png" | "jpeg" => vec![vec![3, 2, 0, 0, 255, 255, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24]],
        "names" => vec![b"A.app/Contents/x".to_vec(), b"../x".to_vec(), b"a/./b".to_vec(), b"/abs".to_vec()],
        _ => vec![Vec::new()],
    }
}

// ------------------------------------------------------------------ targets

pub struct Ctx {
    pub scratch: PathBuf,
    pub daemon: Option<std::sync::Arc<crate::daemon::Daemon>>,
    counter: u64,
}

/// Run one input; Ok(signature) or Err(invariant violation).
pub fn exec(target: &str, data: &[u8], ctx: &mut Ctx) -> Result<String, String> {
    let sig = |r: &Result<String, String>| -> String {
        match r {
            Ok(_) => "ok".into(),
            Err(e) => e.chars().filter(|c| !c.is_ascii_digit()).take(48).collect(),
        }
    };
    let text = String::from_utf8_lossy(data);
    match target {
        "json" => {
            let r = Json::parse(&text);
            if let Ok(v) = &r {
                let again = Json::parse(&v.to_string())
                    .map_err(|e| format!("round trip failed to parse: {e}"))?;
                if again != *v {
                    return Err(format!("round trip changed the value: {v}"));
                }
                if Json::parse(&v.pretty()).ok().as_ref() != Some(v) {
                    return Err("pretty round trip changed the value".into());
                }
            }
            Ok(sig(&r.map(|_| String::new())))
        }
        "plist" => {
            let r = crate::plist::parse(data);
            if let Ok(v) = &r {
                let bin = crate::plist::write_binary(v);
                let back = crate::plist::parse(&bin)
                    .map_err(|e| format!("binary round trip failed: {e}"))?;
                if back.to_string() != v.to_string() {
                    return Err(format!("binary round trip changed the value: {v}"));
                }
            }
            Ok(sig(&r.map(|_| String::new())))
        }
        "inflate" => {
            let r = crate::codec::inflate(data, 1 << 20);
            if let Ok(out) = &r
                && out.len() > (1 << 20) + 258
            {
                return Err("inflate exceeded its limit".into());
            }
            let packed = crate::codec::deflate(data);
            match crate::codec::inflate(&packed, data.len()) {
                Ok(back) if back == data => {}
                _ => return Err("deflate/inflate round trip failed".into()),
            }
            Ok(sig(&r.map(|_| String::new())))
        }
        "zip" => {
            ctx.counter += 1;
            let dest = ctx.scratch.join(format!("zip-{}", ctx.counter));
            let r = crate::zip::extract(data, &dest).map(|n| n.to_string());
            check_inside(&dest)?;
            let _ = std::fs::remove_dir_all(&dest);
            Ok(sig(&r))
        }
        "http" => {
            let spool = ctx.scratch.join("spool");
            let r =
                crate::http::parse_request(&mut std::io::BufReader::new(data), Some(&spool), None);
            let s = match &r {
                Ok(req) => {
                    if req.body.len() > crate::http::limits::BODY {
                        return Err("in-memory body over the limit".into());
                    }
                    "ok".to_string()
                }
                Err(e) => format!("{} {}", e.status, sig(&Err(e.message.clone()))),
            };
            Ok(s)
        }
        "websocket" => {
            let mut r = data;
            let mut n = 0;
            let last = loop {
                match crate::ws::read_client_frame(&mut r) {
                    Ok((_, p)) => {
                        if p.len() as u64 > crate::ws::MAX_CLIENT_FRAME {
                            return Err("frame over the limit".into());
                        }
                        n += 1;
                    }
                    Err(e) => break e.to_string(),
                }
                if n > 10_000 {
                    break "many".into();
                }
            };
            Ok(sig(&Err(last)))
        }
        "mcp" => {
            let d = ctx.daemon.as_ref().ok_or("no daemon")?;
            let reply = crate::mcp::handle_message(d, &text);
            if let Some(r) = &reply {
                Json::parse(r).map_err(|e| format!("MCP reply is not JSON: {e}"))?;
            }
            Ok(match reply {
                Some(r) if r.contains("\"error\"") => "rpc-error".into(),
                Some(r) if r.contains("\"isError\":true") => "tool-error".into(),
                Some(_) => "ok".into(),
                None => "notification".into(),
            })
        }
        "base64" => {
            let r = crate::codec::base64_decode(&text);
            if let Ok(b) = &r {
                let back = crate::codec::base64_decode(&crate::codec::base64(b))
                    .map_err(|e| e.to_string())?;
                if &back != b {
                    return Err("base64 round trip failed".into());
                }
            }
            Ok(sig(&r.map(|_| String::new())))
        }
        "percent" => {
            let s = crate::http::percent_decode(&text);
            let enc = crate::http::percent_encode(&s);
            if crate::http::percent_decode(&enc) != s.replace('+', " ") && !s.contains('+') {
                return Err("percent round trip failed".into());
            }
            Ok("ok".into())
        }
        "png" | "jpeg" => {
            let w = 1 + *data.first().unwrap_or(&1) as usize % 48;
            let h = 1 + *data.get(1).unwrap_or(&1) as usize % 48;
            let mut px: Vec<u8> = data
                .iter()
                .skip(2)
                .copied()
                .cycle()
                .take(w * h * 4)
                .collect();
            px.resize(w * h * 4, 0);
            if target == "png" {
                let png = crate::codec::png_from_bgra(&px, w, h);
                let idat_at = png.windows(4).position(|x| x == b"IDAT").ok_or("no IDAT")?;
                let len =
                    u32::from_be_bytes(png[idat_at - 4..idat_at].try_into().unwrap()) as usize;
                let z = &png[idat_at + 4..idat_at + 4 + len];
                let raw = crate::codec::inflate(&z[2..z.len() - 4], 1 << 24)
                    .map_err(|e| format!("PNG IDAT does not inflate: {e}"))?;
                if raw.len() != (w * 4 + 1) * h {
                    return Err("PNG has the wrong raw size".into());
                }
            } else {
                let j = crate::codec::jpeg_from_bgra(&px, w, h, 1 + data.len() as u8 % 100);
                if !j.starts_with(&[0xff, 0xd8]) || !j.ends_with(&[0xff, 0xd9]) {
                    return Err("JPEG lacks SOI/EOI".into());
                }
            }
            Ok(format!("{w}x{h}"))
        }
        "names" => {
            let r = crate::zip::safe_name(&text);
            if let Ok(p) = &r
                && p.components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(format!("safe_name accepted {text:?}"));
            }
            if crate::zip::safe_link(&text)
                && (text.starts_with('/') || text.split('/').any(|c| c == ".."))
            {
                return Err(format!("safe_link accepted {text:?}"));
            }
            Ok(sig(&r.map(|_| String::new())))
        }
        // A planted bug, for checking that the fuzzer finds and records panics.
        "canary" => {
            if let Ok(v) = Json::parse(&text)
                && depth(&v) >= 6
            {
                panic!("canary: JSON nested 6 deep");
            }
            Ok("ok".into())
        }
        _ => Err(format!("unknown target {target}")),
    }
}

fn depth(v: &Json) -> usize {
    match v {
        Json::Arr(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        Json::Obj(m) => 1 + m.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Every path under `dest` resolves inside it (symlinks included).
fn check_inside(dest: &Path) -> Result<(), String> {
    let Ok(root) = dest.canonicalize() else {
        return Ok(());
    };
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let meta = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                if let Ok(target) = p.canonicalize()
                    && !target.starts_with(&root)
                {
                    return Err(format!("{} resolves outside the destination", p.display()));
                }
                let link = std::fs::read_link(&p).map_err(|e| e.to_string())?;
                if link.is_absolute()
                    || link
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                {
                    return Err(format!("{} -> {} escapes", p.display(), link.display()));
                }
            } else if meta.is_dir() {
                stack.push(p);
            } else if meta.permissions().mode_bits() & 0o7000 != 0 {
                return Err(format!("{} has setuid/setgid/sticky bits", p.display()));
            }
        }
    }
    Ok(())
}

trait ModeBits {
    fn mode_bits(&self) -> u32;
}
impl ModeBits for std::fs::Permissions {
    fn mode_bits(&self) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        self.mode()
    }
}

pub struct Report {
    pub target: String,
    pub execs: u64,
    pub seconds: f64,
    pub corpus: usize,
    pub outcomes: usize,
    pub failures: Vec<(String, PathBuf)>,
    pub slowest: Duration,
}

/// Fuzz `target` for `iterations` inputs or `limit` time, whichever is first.
/// Failing inputs are written to `crashes/`.
pub fn run(target: &str, seed: u64, iterations: u64, limit: Duration, work: &Path) -> Report {
    let started = Instant::now();
    let scratch = work.join(format!("{target}-{}", crate::store::random_hex(4)));
    let _ = std::fs::create_dir_all(&scratch);
    let daemon = if target == "mcp" {
        crate::daemon::Daemon::new(
            crate::store::Paths {
                home: scratch.join("home"),
            },
            None,
        )
        .ok()
        .map(std::sync::Arc::new)
    } else {
        None
    };
    let mut ctx = Ctx {
        scratch: scratch.clone(),
        daemon,
        counter: 0,
    };
    let mut corpus = seeds(target);
    let mut outcomes = BTreeSet::new();
    let mut rng = Rng::new(seed ^ crate::codec::crc32(target.as_bytes()) as u64);
    let mut failures = Vec::new();
    let mut slowest = Duration::ZERO;
    let mut execs = 0;
    let crashes = work.join("crashes");
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut queue: Vec<Vec<u8>> = corpus.clone();
    while execs < iterations && started.elapsed() < limit {
        let input = match queue.pop() {
            Some(i) => i,
            None => {
                let a = &corpus[rng.below(corpus.len())];
                let b = &corpus[rng.below(corpus.len())];
                mutate(&mut rng, a, b)
            }
        };
        execs += 1;
        let t = Instant::now();
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| exec(target, &input, &mut ctx)));
        let took = t.elapsed();
        slowest = slowest.max(took);
        let failure = match result {
            Err(p) => Some(format!(
                "panic: {}",
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default()
            )),
            Ok(Err(e)) => Some(e),
            Ok(Ok(sig)) => {
                if took > SLOW {
                    Some(format!("slow: {} ms", took.as_millis()))
                } else {
                    if outcomes.insert(sig) && corpus.len() < 4096 {
                        corpus.push(input.clone());
                    }
                    None
                }
            }
        };
        if let Some(why) = failure {
            let _ = std::fs::create_dir_all(&crashes);
            let path = crashes.join(format!("{target}-{:08x}", crate::codec::crc32(&input)));
            let _ = std::fs::write(&path, &input);
            if failures.len() < 20 {
                failures.push((why, path));
            }
        }
    }
    std::panic::set_hook(quiet);
    let _ = std::fs::remove_dir_all(&scratch);
    Report {
        target: target.into(),
        execs,
        seconds: started.elapsed().as_secs_f64(),
        corpus: corpus.len(),
        outcomes: outcomes.len(),
        failures,
        slowest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_fuzzer_finds_a_planted_bug() {
        let work = std::env::temp_dir().join(format!("sabled-canary-{}", std::process::id()));
        let r = run("canary", 1, 2_000_000, Duration::from_secs(60), &work);
        let _ = std::fs::remove_dir_all(&work);
        assert!(
            r.failures.iter().any(|(why, _)| why.contains("canary")),
            "the canary was not found in {} execs",
            r.execs
        );
    }

    #[test]
    fn every_parser_survives_a_short_deterministic_run() {
        let work = std::env::temp_dir().join(format!("sabled-fuzz-{}", std::process::id()));
        let mut bad = Vec::new();
        for t in TARGETS {
            let n = match *t {
                "zip" => 1500,
                "mcp" => 1500,
                _ => 4000,
            };
            let r = run(t, 1, n, Duration::from_secs(60), &work);
            for (why, path) in &r.failures {
                bad.push(format!("{t}: {why} ({})", path.display()));
            }
        }
        let _ = std::fs::remove_dir_all(&work);
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
