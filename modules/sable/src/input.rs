//! Input events for apps on the real iOS runtime, delivered to Sable's agent
//! (modules/sable/agent) through `--input` as JSON lines and handed to it as
//! fixed 128-byte records by agent call `wait_input` (darwin/agent.rs).
//!
//! Lines (coordinates in points, origin top-left; at most 512 bytes):
//!
//!   {"type":"touch","phase":"began|moved|ended|cancelled","x":X,"y":Y}
//!   {"type":"touch","phase":"...","touches":[[X,Y],[X,Y]]}      up to 5 fingers
//!   {"type":"key","usage":U,"down":true|false}                  HID keyboard page (7) usage
//!   {"type":"button","button":"home|lock|volume_up|volume_down","down":true|false}
//!   {"type":"orientation","orientation":"portrait|portrait_upside_down|landscape_left|landscape_right"}
//!   {"type":"quit"}
//!
//! Record (little endian):
//!   0 u32 kind (1 touch, 3 quit, 4 key, 6 button, 7 orientation)
//!   4 u32 sequence
//!   8 u32 phase (touch: 1 began, 2 moved, 3 ended, 4 cancelled; key/button: 1 down, 0 up)
//!  12 u32 count (touch: fingers)
//!  16 f64 x[5], 56 f64 y[5]
//!  96 u32 code (key: usage; button: 1 home, 2 lock, 3 volume up, 4 volume down;
//!               orientation: 1 portrait, 2 upside down, 3 landscape left, 4 landscape right)
//! 100 u32 optional delivery receipt (0 when none), 104..128 reserved (0)
use crate::Result;

pub const RECORD: usize = 128;
pub const MAX_FINGERS: usize = 5;
pub const MAX_LINE: usize = 512;

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Touch { phase: u32, points: Vec<(f64, f64)> },
    Key { usage: u32, down: bool },
    Button { code: u32, down: bool },
    Orientation(u32),
    Quit,
}

impl Input {
    pub fn kind(&self) -> u32 {
        match self {
            Input::Touch { .. } => 1,
            Input::Quit => 3,
            Input::Key { .. } => 4,
            Input::Button { .. } => 6,
            Input::Orientation(_) => 7,
        }
    }
    pub fn record(&self, sequence: u32) -> [u8; RECORD] {
        let mut r = [0u8; RECORD];
        let put = |r: &mut [u8; RECORD], at: usize, v: u32| {
            r[at..at + 4].copy_from_slice(&v.to_le_bytes())
        };
        put(&mut r, 0, self.kind());
        put(&mut r, 4, sequence);
        match self {
            Input::Touch { phase, points } => {
                put(&mut r, 8, *phase);
                put(&mut r, 12, points.len() as u32);
                for (i, (x, y)) in points.iter().enumerate() {
                    r[16 + 8 * i..24 + 8 * i].copy_from_slice(&x.to_le_bytes());
                    r[56 + 8 * i..64 + 8 * i].copy_from_slice(&y.to_le_bytes());
                }
            }
            Input::Key { usage, down } => {
                put(&mut r, 8, *down as u32);
                put(&mut r, 96, *usage);
            }
            Input::Button { code, down } => {
                put(&mut r, 8, *down as u32);
                put(&mut r, 96, *code);
            }
            Input::Orientation(o) => put(&mut r, 96, *o),
            Input::Quit => {}
        }
        r
    }
}

/// A tiny strict JSON reader for exactly this grammar: one flat object whose
/// values are strings, numbers, booleans or an array of [number, number] pairs.
struct P<'a> {
    b: &'a [u8],
    i: usize,
}
#[derive(Debug)]
enum V {
    S(String),
    N(f64),
    B(bool),
    Pairs(Vec<(f64, f64)>),
}
impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t') {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> Option<()> {
        self.ws();
        (self.b.get(self.i) == Some(&c)).then(|| self.i += 1)
    }
    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let start = self.i;
        while self.i < self.b.len() && self.b[self.i] != b'"' {
            if self.b[self.i] == b'\\' || self.b[self.i] < 0x20 {
                return None;
            }
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i])
            .ok()?
            .to_string();
        self.eat(b'"')?;
        Some(s)
    }
    fn number(&mut self) -> Option<f64> {
        self.ws();
        let start = self.i;
        while self.i < self.b.len()
            && matches!(
                self.b[self.i],
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'
            )
        {
            self.i += 1;
        }
        let n: f64 = std::str::from_utf8(&self.b[start..self.i])
            .ok()?
            .parse()
            .ok()?;
        n.is_finite().then_some(n)
    }
    fn value(&mut self) -> Option<V> {
        self.ws();
        match self.b.get(self.i)? {
            b'"' => self.string().map(V::S),
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(V::B(true))
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(V::B(false))
            }
            b'[' => {
                self.i += 1;
                let mut pairs = Vec::new();
                loop {
                    self.eat(b'[')?;
                    let x = self.number()?;
                    self.eat(b',')?;
                    let y = self.number()?;
                    self.eat(b']')?;
                    pairs.push((x, y));
                    if pairs.len() > MAX_FINGERS {
                        return None;
                    }
                    self.ws();
                    match self.b.get(self.i)? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Some(V::Pairs(pairs));
                        }
                        _ => return None,
                    }
                }
            }
            _ => self.number().map(V::N),
        }
    }
    fn object(&mut self) -> Option<Vec<(String, V)>> {
        self.eat(b'{')?;
        let mut out: Vec<(String, V)> = Vec::new();
        loop {
            let k = self.string()?;
            self.eat(b':')?;
            let v = self.value()?;
            if out.iter().any(|(e, _)| *e == k) || out.len() >= 8 {
                return None;
            }
            out.push((k, v));
            self.ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    self.ws();
                    return (self.i == self.b.len()).then_some(out);
                }
                _ => return None,
            }
        }
    }
}

/// Parse one input line, with touch coordinates bounded by a `width` x
/// `height` (points) screen.
#[cfg(test)]
fn parse(line: &str, width: f64, height: f64) -> Result<Input> {
    parse_with_receipt(line, width, height).map(|(event, _)| event)
}

pub fn parse_with_receipt(line: &str, width: f64, height: f64) -> Result<(Input, u32)> {
    let bad = |why: &str| format!("malformed input event ({why}): {:?}", line.trim_end());
    let text = line.trim_end_matches(['\r', '\n']);
    if text.len() > MAX_LINE {
        return Err(bad("too long"));
    }
    let mut fields = P {
        b: text.as_bytes(),
        i: 0,
    }
    .object()
    .ok_or_else(|| bad("not a flat JSON object"))?;
    let mut receipt = 0;
    if let Some(i) = fields.iter().position(|(key, _)| *key == "receipt") {
        match fields.remove(i).1 {
            V::N(n) if n >= 1.0 && n <= u32::MAX as f64 && n.fract() == 0.0 => receipt = n as u32,
            _ => return Err(bad("receipt must be a positive 32-bit integer")),
        }
    }
    let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    let only = |keys: &[&str]| fields.iter().all(|(k, _)| keys.contains(&k.as_str()));
    let s = |k: &str| match get(k) {
        Some(V::S(s)) => Some(s.as_str()),
        _ => None,
    };
    let b = |k: &str| match get(k) {
        Some(V::B(b)) => Some(*b),
        _ => None,
    };
    let inside = |(x, y): (f64, f64)| x >= 0.0 && y >= 0.0 && x < width && y < height;
    let event = match s("type") {
        Some("quit") if only(&["type"]) => Ok(Input::Quit),
        Some("touch") => {
            let phase = match s("phase") {
                Some("began") => 1,
                Some("moved") => 2,
                Some("ended") => 3,
                Some("cancelled") => 4,
                _ => return Err(bad("phase must be began, moved, ended or cancelled")),
            };
            let points = match (get("touches"), get("x"), get("y")) {
                (Some(V::Pairs(p)), None, None) if only(&["type", "phase", "touches"]) => p.clone(),
                (None, Some(V::N(x)), Some(V::N(y))) if only(&["type", "phase", "x", "y"]) => {
                    vec![(*x, *y)]
                }
                _ => return Err(bad("a touch has x and y, or touches: [[x, y], ...]")),
            };
            if points.is_empty() || points.len() > MAX_FINGERS {
                return Err(bad("1 to 5 touches"));
            }
            if !points.iter().all(|p| inside(*p)) {
                return Err(bad(&format!(
                    "a touch is off the {width}x{height} point screen"
                )));
            }
            Ok(Input::Touch { phase, points })
        }
        Some("key") if only(&["type", "usage", "down"]) => {
            let usage = match get("usage") {
                Some(V::N(u)) if u.fract() == 0.0 && (4.0..=0xE7 as f64).contains(u) => *u as u32,
                _ => return Err(bad("usage must be a HID keyboard usage, 4..231")),
            };
            Ok(Input::Key {
                usage,
                down: b("down").ok_or_else(|| bad("down must be true or false"))?,
            })
        }
        Some("button") if only(&["type", "button", "down"]) => {
            let code = match s("button") {
                Some("home") => 1,
                Some("lock") => 2,
                Some("volume_up") => 3,
                Some("volume_down") => 4,
                _ => return Err(bad("button must be home, lock, volume_up or volume_down")),
            };
            Ok(Input::Button {
                code,
                down: b("down").ok_or_else(|| bad("down must be true or false"))?,
            })
        }
        Some("orientation") if only(&["type", "orientation"]) => {
            Ok(Input::Orientation(match s("orientation") {
                Some("portrait") => 1,
                Some("portrait_upside_down") => 2,
                Some("landscape_left") => 3,
                Some("landscape_right") => 4,
                _ => {
                    return Err(bad(
                        "orientation must be portrait, portrait_upside_down, landscape_left or landscape_right",
                    ));
                }
            }))
        }
        _ => Err(bad("unknown type or fields")),
    }?;
    Ok((event, receipt))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tagged_input_keeps_its_receipt() {
        for (field, want) in [
            ("", Some(0)),
            (",\"receipt\":37", Some(37)),
            (",\"receipt\":-1", None),
            (",\"receipt\":1.5", None),
        ] {
            let line = format!(r#"{{"type":"touch","phase":"ended","x":1,"y":1{field}}}"#);
            assert_eq!(
                parse_with_receipt(&line, 2.0, 2.0).ok().map(|(_, id)| id),
                want
            );
        }
    }

    #[test]
    fn lines_and_records() {
        let t = parse(
            r#"{"type":"touch","phase":"moved","touches":[[10,20],[30.5,40]]}"#,
            402.0,
            874.0,
        )
        .unwrap();
        assert_eq!(
            t,
            Input::Touch {
                phase: 2,
                points: vec![(10.0, 20.0), (30.5, 40.0)]
            }
        );
        let r = t.record(9);
        assert_eq!(&r[..16], &[1, 0, 0, 0, 9, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(f64::from_le_bytes(r[24..32].try_into().unwrap()), 30.5);
        assert_eq!(f64::from_le_bytes(r[64..72].try_into().unwrap()), 40.0);
        let single = parse(
            r#"{"x":1,"type":"touch","y":2,"phase":"began"}"#,
            402.0,
            874.0,
        )
        .unwrap();
        assert_eq!(
            single,
            Input::Touch {
                phase: 1,
                points: vec![(1.0, 2.0)]
            }
        );
        let k = parse(r#"{"type":"key","usage":4,"down":true}"#, 1.0, 1.0).unwrap();
        assert_eq!(k.record(1)[96], 4);
        assert_eq!(
            parse(
                r#"{"type":"button","button":"home","down":false}"#,
                1.0,
                1.0
            )
            .unwrap(),
            Input::Button {
                code: 1,
                down: false
            }
        );
        assert_eq!(
            parse(
                r#"{"type":"orientation","orientation":"landscape_left"}"#,
                1.0,
                1.0
            )
            .unwrap(),
            Input::Orientation(3)
        );
        for bad in [
            r#"{"type":"touch","phase":"began","x":402,"y":1}"#,
            r#"{"type":"touch","phase":"began","x":1,"y":1,"z":1}"#,
            r#"{"type":"touch","phase":"began","touches":[]}"#,
            r#"{"type":"touch","phase":"began","touches":[[1,1],[1,1],[1,1],[1,1],[1,1],[1,1]]}"#,
            r#"{"type":"key","usage":3,"down":true}"#,
            r#"{"type":"key","usage":4}"#,
            r#"{"type":"button","button":"power","down":true}"#,
            r#"{"type":"quit","x":1}"#,
            r#"{"type":"touch","phase":"began","x":1,"y":1} x"#,
            r#"{"type":"touch","phase":"began","x":1e999,"y":1}"#,
        ] {
            assert!(parse(bad, 402.0, 874.0).is_err(), "{bad}");
        }
    }
}
