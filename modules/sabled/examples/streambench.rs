//! Measure live-stream cost: one stream per phone on one or more sabled
//! daemons, as the dashboard opens them, for a fixed time. Prints bytes and
//! messages per second (total and per phone) and each daemon's CPU use.
//!
//!   streambench --secs 30 --mode mjpeg|ws|tiles --query 'frame=1&scale=0.6' \
//!               ADDR[=PID] [ADDR[=PID] ...]
//!
//! PID (the daemon's process id) adds its CPU time from /proc (Linux).
//! Every phone with a running app on each daemon gets one stream.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn cpu(pid: u32) -> Option<f64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let f: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some((f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?) / 100.0)
}

fn get(addr: &str, path: &str) -> String {
    let mut s = TcpStream::connect(addr).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out.split_once("\r\n\r\n")
        .map(|x| x.1.to_string())
        .unwrap_or_default()
}

/// Ids of the phones with a running app (a crude scan of /v1/devices).
fn running(addr: &str) -> Vec<String> {
    let body = get(addr, "/v1/devices");
    let v = sabled::json::Json::parse(&body).unwrap_or(sabled::json::Json::Null);
    v.as_array()
        .iter()
        .filter(|d| d.get("app").and_then(|a| a.bool("running")) == Some(true))
        .filter_map(|d| d.str("id").map(str::to_string))
        .collect()
}

fn stream(
    addr: String,
    id: String,
    mode: String,
    query: String,
    bytes: Arc<AtomicU64>,
    msgs: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
) {
    let mut s = TcpStream::connect(&addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let ws = mode != "mjpeg";
    let path = if ws {
        format!(
            "/v1/devices/{id}/ws?{query}{}",
            if mode == "tiles" { "&tiles=1" } else { "" }
        )
    } else {
        format!("/v1/devices/{id}/stream?{query}")
    };
    if ws {
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
    } else {
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    }
    let mut r = BufReader::with_capacity(1 << 20, s);
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
    }
    let mut buf = vec![0u8; 1 << 16];
    while !stop.load(Ordering::Relaxed) {
        if ws {
            let mut h = [0u8; 2];
            if r.read_exact(&mut h).is_err() {
                continue;
            }
            let mut len = (h[1] & 0x7f) as u64;
            let mut extra = 0;
            if len == 126 {
                let mut l = [0u8; 2];
                r.read_exact(&mut l).unwrap();
                len = u16::from_be_bytes(l) as u64;
                extra = 2;
            } else if len == 127 {
                let mut l = [0u8; 8];
                r.read_exact(&mut l).unwrap();
                len = u64::from_be_bytes(l);
                extra = 8;
            }
            let mut left = len as usize;
            while left > 0 {
                let n = r.read(&mut buf[..left.min(1 << 16)]).unwrap_or(0);
                if n == 0 && stop.load(Ordering::Relaxed) {
                    return;
                }
                left -= n;
            }
            if h[0] & 0x0f == 2 {
                bytes.fetch_add(len + 2 + extra, Ordering::Relaxed);
                msgs.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            match r.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    bytes.fetch_add(n as u64, Ordering::Relaxed);
                    msgs.fetch_add(
                        buf[..n]
                            .windows(12)
                            .filter(|w| w == b"--sableframe")
                            .count() as u64,
                        Ordering::Relaxed,
                    );
                }
                Err(_) => {}
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut secs, mut mode, mut query, mut targets) = (
        30.0f64,
        "ws".to_string(),
        "frame=1&scale=0.6".to_string(),
        Vec::new(),
    );
    while let Some(a) = args.next() {
        match a.as_str() {
            "--secs" => secs = args.next().unwrap().parse().unwrap(),
            "--mode" => mode = args.next().unwrap(),
            "--query" => query = args.next().unwrap(),
            t => targets.push(t.to_string()),
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (bytes, msgs) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let mut threads = Vec::new();
    let mut pids = Vec::new();
    let mut phones = 0;
    for t in &targets {
        let (addr, pid) = match t.split_once('=') {
            Some((a, p)) => (a.to_string(), p.parse::<u32>().ok()),
            None => (t.clone(), None),
        };
        pids.extend(pid);
        for id in running(&addr) {
            phones += 1;
            let (a, m, q, b, n, s) = (
                addr.clone(),
                mode.clone(),
                query.clone(),
                bytes.clone(),
                msgs.clone(),
                stop.clone(),
            );
            threads.push(std::thread::spawn(move || stream(a, id, m, q, b, n, s)));
        }
    }
    // let the first (whole) images arrive, then measure a steady window
    std::thread::sleep(Duration::from_secs(3));
    let (b0, m0) = (bytes.load(Ordering::Relaxed), msgs.load(Ordering::Relaxed));
    let c0: Vec<Option<f64>> = pids.iter().map(|p| cpu(*p)).collect();
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs_f64(secs));
    let dt = t0.elapsed().as_secs_f64();
    let (b1, m1) = (bytes.load(Ordering::Relaxed), msgs.load(Ordering::Relaxed));
    let c1: Vec<Option<f64>> = pids.iter().map(|p| cpu(*p)).collect();
    stop.store(true, Ordering::Relaxed);
    let cpu_s: f64 = c0
        .iter()
        .zip(&c1)
        .filter_map(|(a, b)| Some(b.as_ref()? - a.as_ref()?))
        .sum();
    let bps = (b1 - b0) as f64 / dt;
    println!(
        "{{\"mode\":\"{mode}\",\"query\":\"{query}\",\"phones\":{phones},\"secs\":{dt:.1},\"bytes_per_s\":{bps:.0},\"kbit_per_s_per_phone\":{:.1},\"msgs_per_s\":{:.1},\"daemon_cpu_cores\":{:.3},\"daemon_cpu_pct_per_phone\":{:.2}}}",
        bps * 8.0 / 1000.0 / phones.max(1) as f64,
        (m1 - m0) as f64 / dt,
        cpu_s / dt,
        cpu_s / dt * 100.0 / phones.max(1) as f64
    );
    std::process::exit(0);
}
