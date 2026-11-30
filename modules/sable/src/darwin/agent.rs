//! Host side of Sable's in-process agent (modules/sable/agent): the agent
//! renders the app's key window on the CPU and hands the pixels over, and
//! asks for input events, with `svc #0x80` and x16 = BASE + call.
//!
//!   BASE+0 present(pixels, width, height, stride, x, y, w, h) -> frame number;
//!          (x, y, w, h) is the region that changed since the last frame, in
//!          pixels (w = 0: the whole frame)
//!   BASE+1 wait_event(record32*) -> kind (1 began, 2 ended, 3 quit, 0 no input)
//!   BASE+2 log(cstring)
//!   BASE+3 wait_input(record128*, capacity) -> kind (crate::input: touches with
//!          phases and up to 5 fingers, HID keys, buttons, orientation; 3 quit)
//!   BASE+4 mig_routine(name cstring, number): the number this runtime's client
//!          stub uses for a MIG routine Sable serves (they move between iOS
//!          versions; the agent reads them from the app's own frameworks)
//!   BASE+5 display(width_px, height_px, scale * 1000): the screen the app
//!          runs on (from its device type), for input bounds
//!
//!   BASE+6 unsupported_service(kind): 1 for documents, 2 for photos, 3 for Copy.
//!
//! Frames go to the shared-memory frame ring (`--frame-ring`/`--frame-notify`,
//! ui::FrameRing, sized to the app's real screen) or, without a ring, to
//! `--frames DIR` as NNNN.bgra files. Pixels are BGRA8, premultiplied,
//! sRGB, rows tightly packed. Sable copies them unchanged.

use super::trap::Frame;
use super::{Ret, log, rd_bytes, read_cstr, wr_bytes};
use crate::ui::{Event, FrameRing};
use std::io::{BufRead, Write};
use std::sync::Mutex;

pub const BASE: u64 = 0x0AB2_0000;

/// The app's screen as the agent reported it: (width px, height px, scale * 1000).
static DISPLAY: Mutex<Option<(f64, f64, f64)>> = Mutex::new(None);

#[derive(Default)]
pub struct Options {
    pub ring: Option<String>,
    pub notify: Option<String>,
    pub slots: u32,
    pub frames: Option<String>,
    pub input: Option<String>,
}

pub static OPTIONS: Mutex<Option<Options>> = Mutex::new(None);

struct State {
    ring: Option<FrameRing>,
    presented: u32,
    receipts: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    ring: None,
    presented: 0,
    receipts: false,
});

/// Input is read on the agent's input thread, which blocks in wait_event;
/// it has its own lock so presenting frames never waits for input.
struct Input {
    reader: Option<std::io::BufReader<std::fs::File>>,
    sequence: u32,
}

static INPUT: Mutex<Input> = Mutex::new(Input {
    reader: None,
    sequence: 0,
});

fn present(ptr: u64, w: u64, h: u64, stride: u64, dirty: [u64; 4]) -> Ret {
    if w == 0 || h == 0 || w > 16384 || h > 16384 || stride < w * 4 {
        return Ret::Raw(u64::MAX);
    }
    // the changed rectangle; the whole frame when no region is given
    let (x0, x1, y0, y1) = if dirty[2] == 0 || dirty[3] == 0 {
        (0, w, 0, h)
    } else {
        // The agent passes CGRect origins as signed machine words.
        let clip = |origin: u64, size: u64, limit: u64| {
            let lo = origin as i64;
            let hi = lo.saturating_add_unsigned(size);
            (
                lo.clamp(0, limit as i64) as u64,
                hi.clamp(0, limit as i64) as u64,
            )
        };
        let (x0, x1) = clip(dirty[0], dirty[2], w);
        let (y0, y1) = clip(dirty[1], dirty[3], h);
        (x0, x1, y0, y1)
    };
    // tightly packed frames are used in place; others are packed first
    let packed: Vec<u8>;
    let pixels: &[u8] = if stride == w * 4 {
        rd_bytes(ptr, (w * h * 4) as usize)
    } else {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            v.extend_from_slice(rd_bytes(ptr + row * stride, (w * 4) as usize));
        }
        packed = v;
        &packed
    };
    let opts = OPTIONS.lock().unwrap();
    let opts = opts.as_ref();
    let mut st = STATE.lock().unwrap();
    st.presented += 1;
    if st.presented == 1 {
        super::prof::mark("first frame");
        super::prof::first_frame();
        super::prefetch::record();
    }
    let n = st.presented;
    if let (Some(path), Some(notify)) = (
        opts.and_then(|o| o.ring.clone()),
        opts.and_then(|o| o.notify.clone()),
    ) {
        if st.ring.is_none() {
            let f = match std::fs::OpenOptions::new().write(true).open(&notify) {
                Ok(f) => f,
                Err(e) => {
                    log(&format!("agent: cannot open frame notify {notify}: {e}"));
                    return Ret::Raw(u64::MAX);
                }
            };
            match FrameRing::create_sized(&path, f, opts.map_or(4, |o| o.slots.max(1)), 0, w, h) {
                Ok(mut r) => {
                    if st.receipts {
                        let _ = writeln!(r.notify, "input_receipts");
                    }
                    st.ring = Some(r);
                }
                Err(e) => {
                    log(&format!("agent: frame ring: {e}"));
                    return Ret::Raw(u64::MAX);
                }
            }
        }
        let ring = st.ring.as_mut().unwrap();
        if ring.width != w || ring.height != h {
            // the screen rotated: the same pixels, width and height swapped
            if let Err(e) = ring.resize(w, h) {
                log(&format!("agent: {e}"));
                return Ret::Raw(u64::MAX);
            }
        }
        // a frame wider than tall is the app in landscape: which way the device turned
        ring.orientation = match ORIENTATION.load(std::sync::atomic::Ordering::Relaxed) {
            o @ (3 | 4) if w > h => o,
            2 if w < h => 2,
            _ => 1,
        };
        if let Err(e) = ring.present_rect(n, pixels, x0, x1, y0, y1) {
            log(&format!("agent: present: {e}"));
            return Ret::Raw(u64::MAX);
        }
    } else if let Some(dir) = opts.and_then(|o| o.frames.clone()) {
        let _ = std::fs::create_dir_all(&dir);
        let stem = format!("{dir}/{n:04}");
        let ok = std::fs::write(format!("{stem}.bgra"), pixels).is_ok()
            && std::fs::write(format!("{stem}.txt"), format!("{w} {h}\n")).is_ok();
        if !ok {
            return Ret::Raw(u64::MAX);
        }
    }
    crate::trace!("agent: presented frame {n} ({w}x{h})");
    Ret::Raw(n as u64)
}

fn wait_event(rec: u64, frame: &Frame) -> Ret {
    let path = OPTIONS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|o| o.input.clone());
    let Some(path) = path else { return Ret::Raw(0) };
    // screen bounds in points, for validation: the agent's display(), else
    // SABLE_SCREEN_* (pixels and scale)
    let env = |k: &str, d: f64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(d)
    };
    let (w, h, s) = DISPLAY.lock().unwrap().unwrap_or((
        env("SABLE_SCREEN_WIDTH", 1206.0),
        env("SABLE_SCREEN_HEIGHT", 2622.0),
        env("SABLE_SCREEN_SCALE", 3.0),
    ));
    let _ = frame;
    loop {
        let mut st = INPUT.lock().unwrap();
        if st.reader.is_none() {
            match std::fs::File::open(&path) {
                Ok(f) => st.reader = Some(std::io::BufReader::new(f)),
                Err(e) => {
                    log(&format!("agent: cannot open input {path}: {e}"));
                    return Ret::Raw(0);
                }
            }
        }
        let mut line = String::new();
        let n = st
            .reader
            .as_mut()
            .unwrap()
            .read_line(&mut line)
            .unwrap_or(0);
        if n == 0 {
            // writer closed: no more input
            return Ret::Raw(3);
        }
        match crate::ui::parse_event_within(&line, w / s, h / s) {
            Ok(ev) => {
                st.sequence += 1;
                wr_bytes(rec, &ev.record(st.sequence));
                crate::trace!("agent: input {ev:?}");
                return Ret::Raw(match ev {
                    Event::TouchBegan { .. } => 1,
                    Event::TouchEnded { .. } => 2,
                    Event::Quit => 3,
                });
            }
            Err(e) => log(&format!("agent: {e}")),
        }
    }
}

/// Landscape swaps the input bounds (set when an orientation event passes).
static LANDSCAPE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The last orientation event (input wire code), recorded with landscape frames.
static ORIENTATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn screen_points() -> (f64, f64) {
    let env = |k: &str, d: f64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(d)
    };
    // the agent's display() (from the device type), else SABLE_SCREEN_*
    let (pw, ph, s) = DISPLAY.lock().unwrap().unwrap_or((
        env("SABLE_SCREEN_WIDTH", 1206.0),
        env("SABLE_SCREEN_HEIGHT", 2622.0),
        env("SABLE_SCREEN_SCALE", 3.0),
    ));
    let (w, h) = (pw / s, ph / s);
    if LANDSCAPE.load(std::sync::atomic::Ordering::Relaxed) {
        (h, w)
    } else {
        (w, h)
    }
}

/// The richer input call (crate::input). Blocks until a valid event arrives;
/// malformed lines are logged and skipped. Returns 3 (quit) at end of input.
fn wait_input(rec: u64, cap: u64) -> Ret {
    use crate::input::{self, Input};
    if cap < input::RECORD as u64 {
        return Ret::Raw(u64::MAX);
    }
    let path = OPTIONS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|o| o.input.clone());
    let Some(path) = path else { return Ret::Raw(0) };
    loop {
        let mut st = INPUT.lock().unwrap();
        if st.reader.is_none() {
            match std::fs::File::open(&path) {
                Ok(f) => st.reader = Some(std::io::BufReader::new(f)),
                Err(e) => {
                    log(&format!("agent: cannot open input {path}: {e}"));
                    return Ret::Raw(0);
                }
            }
        }
        let mut line = String::new();
        let n = {
            use std::io::Read;
            st.reader
                .as_mut()
                .unwrap()
                .take(input::MAX_LINE as u64 + 2)
                .read_line(&mut line)
                .unwrap_or(0)
        };
        if n == 0 {
            return Ret::Raw(3);
        }
        let (w, h) = screen_points();
        match input::parse_with_receipt(&line, w, h) {
            Ok((ev, receipt)) => {
                if let Input::Orientation(o) = ev {
                    if !STATE.lock().unwrap().receipts {
                        LANDSCAPE.store(o >= 3, std::sync::atomic::Ordering::Relaxed);
                        ORIENTATION.store(o, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                st.sequence += 1;
                let mut record = ev.record(st.sequence);
                record[100..104].copy_from_slice(&receipt.to_le_bytes());
                wr_bytes(rec, &record);
                crate::trace!("agent: input {ev:?}");
                return Ret::Raw(ev.kind() as u64);
            }
            Err(e) => log(&format!("agent: {e}")),
        }
    }
}

pub fn call(n: u64, frame: &mut Frame) -> Ret {
    let a: [u64; 8] = std::array::from_fn(|i| frame.x(i));
    super::note("agent", n as i64, true);
    match n {
        0 => present(a[0], a[1], a[2], a[3], [a[4], a[5], a[6], a[7]]),
        1 => wait_event(a[0], frame),
        2 => {
            if super::prof::TIMING.load(std::sync::atomic::Ordering::Relaxed) {
                log(&format!(
                    "agent: +{:.1} ms {}",
                    super::prof::elapsed_ms(),
                    read_cstr(a[0])
                ));
            } else {
                log(&format!("agent: {}", read_cstr(a[0])));
            }
            Ret::Raw(0)
        }
        4 => {
            let name = read_cstr(a[0]);
            match super::services::set_routine(&name, a[1] as u32) {
                true => Ret::Raw(0),
                false => {
                    log(&format!("agent: unknown MIG routine {name}"));
                    Ret::Raw(u64::MAX)
                }
            }
        }
        3 => wait_input(a[0], a[1]),
        5 => {
            if a[0] > 0 && a[1] > 0 && a[2] > 0 {
                STATE.lock().unwrap().receipts = a[3] == 1;
                *DISPLAY.lock().unwrap() = Some((a[0] as f64, a[1] as f64, a[2] as f64 / 1000.0));
            }
            Ret::Raw(0)
        }
        7 => {
            // Sent on the main thread after input dispatch and a render opportunity.
            if let Some(ring) = STATE.lock().unwrap().ring.as_mut() {
                let _ = writeln!(ring.notify, "input_complete {}", a[0] as u32);
            }
            Ret::Raw(0)
        }
        8 => {
            LANDSCAPE.store(matches!(a[0], 3 | 4), std::sync::atomic::Ordering::Relaxed);
            ORIENTATION.store(a[0] as u32, std::sync::atomic::Ordering::Relaxed);
            Ret::Raw(0)
        }
        6 => {
            let (service, reason) = match a[0] {
                1 => (
                    "document_picker",
                    "file selection requires a separate picker process",
                ),
                2 => (
                    "photo_picker",
                    "the photo library requires a separate picker process",
                ),
                3 => (
                    "pasteboard_copy",
                    "Copy requires this phone's pasteboard service",
                ),
                _ => return Ret::Raw(u64::MAX),
            };
            log(&format!("not_supported: {service}: {reason}"));
            if let Some(ring) = STATE.lock().unwrap().ring.as_mut() {
                let _ = writeln!(ring.notify, "not_supported {service}");
            }
            Ret::Raw(0)
        }
        _ => Ret::Raw(u64::MAX),
    }
}
