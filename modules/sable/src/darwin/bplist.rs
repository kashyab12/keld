//! A small reader for binary property lists (bplist00), enough for
//! CoreSimulator device types (profile.plist, capabilities.plist): integers,
//! reals, booleans, strings, data, arrays and dictionaries. Bounded: offsets
//! and counts are checked against the input, and nesting is limited.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Real(f64),
    String(String),
    Data(Vec<u8>),
    Array(Vec<Value>),
    Dict(Vec<(String, Value)>),
    Other,
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Real(r) => Some(*r),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    offsets: Vec<usize>,
    ref_size: usize,
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |a, &x| (a << 8) | x as u64)
}

impl Reader<'_> {
    fn obj(&self, idx: usize, depth: usize) -> Option<Value> {
        if depth > 32 {
            return None;
        }
        let o = *self.offsets.get(idx)?;
        let marker = *self.b.get(o)?;
        let (hi, lo) = (marker >> 4, (marker & 0xf) as usize);
        // length for strings, data, arrays and dicts
        let len_at = |o: usize| -> Option<(usize, usize)> {
            if lo != 0xf {
                return Some((lo, o + 1));
            }
            let m = *self.b.get(o + 1)?;
            if m >> 4 != 1 {
                return None;
            }
            let n = 1usize << (m & 0xf);
            Some((be(self.b.get(o + 2..o + 2 + n)?) as usize, o + 2 + n))
        };
        Some(match hi {
            0x0 => match lo {
                8 => Value::Bool(false),
                9 => Value::Bool(true),
                _ => Value::Other,
            },
            0x1 => {
                let n = 1usize << lo;
                let v = be(self.b.get(o + 1..o + 1 + n)?);
                Value::Int(v as i64)
            }
            0x2 => {
                let n = 1usize << lo;
                let raw = self.b.get(o + 1..o + 1 + n)?;
                Value::Real(match n {
                    4 => f32::from_be_bytes(raw.try_into().ok()?) as f64,
                    8 => f64::from_be_bytes(raw.try_into().ok()?),
                    _ => return None,
                })
            }
            0x4 => {
                let (n, s) = len_at(o)?;
                Value::Data(self.b.get(s..s.checked_add(n)?)?.to_vec())
            }
            0x5 => {
                let (n, s) = len_at(o)?;
                Value::String(
                    String::from_utf8_lossy(self.b.get(s..s.checked_add(n)?)?).into_owned(),
                )
            }
            0x6 => {
                let (n, s) = len_at(o)?;
                let raw = self.b.get(s..s.checked_add(n.checked_mul(2)?)?)?;
                let u: Vec<u16> = raw
                    .chunks(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Value::String(String::from_utf16_lossy(&u))
            }
            0xa => {
                let (n, s) = len_at(o)?;
                let mut v = Vec::with_capacity(n.min(4096));
                for i in 0..n {
                    let r = be(self
                        .b
                        .get(s + i * self.ref_size..s + (i + 1) * self.ref_size)?)
                        as usize;
                    v.push(self.obj(r, depth + 1)?);
                }
                Value::Array(v)
            }
            0xd => {
                let (n, s) = len_at(o)?;
                let mut v = Vec::with_capacity(n.min(4096));
                for i in 0..n {
                    let k = be(self
                        .b
                        .get(s + i * self.ref_size..s + (i + 1) * self.ref_size)?)
                        as usize;
                    let vs = s + (n + i) * self.ref_size;
                    let r = be(self.b.get(vs..vs + self.ref_size)?) as usize;
                    let key = match self.obj(k, depth + 1)? {
                        Value::String(s) => s,
                        _ => return None,
                    };
                    v.push((key, self.obj(r, depth + 1)?));
                }
                Value::Dict(v)
            }
            _ => Value::Other,
        })
    }
}

/// Parse a bplist00 document; None if it is not one or is malformed.
pub fn parse(b: &[u8]) -> Option<Value> {
    if b.len() < 40 || &b[..8] != b"bplist00" || b.len() > 64 << 20 {
        return None;
    }
    let t = &b[b.len() - 32..];
    let (off_size, ref_size) = (t[6] as usize, t[7] as usize);
    let (count, top, table) = (
        be(&t[8..16]) as usize,
        be(&t[16..24]) as usize,
        be(&t[24..32]) as usize,
    );
    if !(1..=8).contains(&off_size) || !(1..=8).contains(&ref_size) || count > b.len() {
        return None;
    }
    let mut offsets = Vec::with_capacity(count);
    for i in 0..count {
        let s = table.checked_add(i * off_size)?;
        offsets.push(be(b.get(s..s + off_size)?) as usize);
    }
    Reader {
        b,
        offsets,
        ref_size,
    }
    .obj(top, 0)
}

/// Parse a plist file that may be binary (bplist00); XML plists are not read.
pub fn read(path: &str) -> Option<Value> {
    parse(&std::fs::read(path).ok()?)
}
