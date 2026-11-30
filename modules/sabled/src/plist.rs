//! Property lists: read binary (bplist00) and XML plists into [`Json`], and
//! write a binary plist (dicts, arrays, ASCII/UTF-16 strings, bools, integers).
//! Data and dates are read as strings (base64 and ISO text).
use crate::json::Json;
use std::cell::Cell;
use std::collections::BTreeMap;

/// Limits: input size, nesting depth, and values produced (binary plists can
/// share references, so a small file could otherwise expand exponentially).
pub const MAX_BYTES: usize = 16 << 20;
pub const MAX_DEPTH: usize = 32;
pub const MAX_NODES: usize = 200_000;

pub fn parse(data: &[u8]) -> Result<Json, String> {
    if data.len() > MAX_BYTES {
        return Err(format!("plist is over {MAX_BYTES} bytes"));
    }
    if data.starts_with(b"bplist00") {
        Binary::new(data)?.root()
    } else {
        let text =
            std::str::from_utf8(data).map_err(|_| "plist is neither binary nor UTF-8 XML")?;
        Xml::new(text).document()
    }
}

struct Binary<'a> {
    nodes: Cell<usize>,
    out: Cell<usize>,
    data: &'a [u8],
    offsets: Vec<usize>,
    refsize: usize,
    top: usize,
}
impl<'a> Binary<'a> {
    fn new(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 8 + 32 {
            return Err("binary plist too short".into());
        }
        let t = &data[data.len() - 32..];
        let offsize = t[6] as usize;
        let refsize = t[7] as usize;
        let be = |b: &[u8]| b.iter().fold(0u64, |a, &x| a << 8 | x as u64);
        let count = be(&t[8..16]) as usize;
        let top = be(&t[16..24]) as usize;
        let table = be(&t[24..32]) as usize;
        if !(1..=8).contains(&offsize)
            || !(1..=8).contains(&refsize)
            || count == 0
            || count > 1 << 20
            || top >= count
            || table
                .checked_add(count * offsize)
                .is_none_or(|e| e > data.len() - 32)
        {
            return Err("binary plist trailer is invalid".into());
        }
        let offsets = (0..count)
            .map(|i| be(&data[table + i * offsize..table + (i + 1) * offsize]) as usize)
            .collect();
        Ok(Self {
            nodes: Cell::new(0),
            out: Cell::new(0),
            data,
            offsets,
            refsize,
            top,
        })
    }
    fn root(&self) -> Result<Json, String> {
        self.object(self.top, 0)
    }
    fn byte(&self, at: usize) -> Result<u8, String> {
        self.data
            .get(at)
            .copied()
            .ok_or_else(|| "binary plist object out of range".into())
    }
    fn slice(&self, at: usize, len: usize) -> Result<&'a [u8], String> {
        self.data
            .get(at..at.checked_add(len).ok_or("overflow")?)
            .ok_or_else(|| "binary plist object out of range".into())
    }
    fn uint(&self, at: usize, len: usize) -> Result<u64, String> {
        Ok(self
            .slice(at, len)?
            .iter()
            .fold(0u64, |a, &x| a << 8 | x as u64))
    }
    /// Length for marker low nibble; returns (length, start of payload).
    fn length(&self, at: usize, low: u8) -> Result<(usize, usize), String> {
        if low != 0xf {
            return Ok((low as usize, at + 1));
        }
        let m = self.byte(at + 1)?;
        if m & 0xf0 != 0x10 {
            return Err("binary plist length is not an integer".into());
        }
        let n = 1usize << (m & 0xf);
        if n > 8 {
            return Err("binary plist length is too wide".into());
        }
        let len = self.uint(at + 2, n)?;
        if len > self.data.len() as u64 {
            return Err("binary plist length runs past the file".into());
        }
        Ok((len as usize, at + 2 + n))
    }
    /// Charge `bytes` of produced text against the output budget.
    fn spend(&self, bytes: usize) -> Result<(), String> {
        self.out.set(self.out.get() + bytes);
        if self.out.get() > 4 * MAX_BYTES {
            return Err("binary plist expands to too much text".into());
        }
        Ok(())
    }
    fn reference(&self, start: usize, i: usize) -> Result<usize, String> {
        let at = i
            .checked_mul(self.refsize)
            .and_then(|o| o.checked_add(start))
            .ok_or("binary plist reference overflow")?;
        Ok(self.uint(at, self.refsize)? as usize)
    }
    fn object(&self, index: usize, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err("binary plist nests too deeply".into());
        }
        self.nodes.set(self.nodes.get() + 1);
        if self.nodes.get() > MAX_NODES {
            return Err(format!(
                "binary plist expands to more than {MAX_NODES} values"
            ));
        }
        let at = *self
            .offsets
            .get(index)
            .ok_or("binary plist reference out of range")?;
        let marker = self.byte(at)?;
        let (high, low) = (marker >> 4, marker & 0xf);
        Ok(match high {
            0x0 => match marker {
                0x08 => Json::Bool(false),
                0x09 => Json::Bool(true),
                _ => Json::Null,
            },
            0x1 => {
                let n = 1usize << low;
                let v = self.uint(at + 1, n)?;
                Json::Num(if n == 8 { v as i64 as f64 } else { v as f64 })
            }
            0x2 => {
                let n = 1usize << low;
                let b = self.slice(at + 1, n)?;
                Json::Num(match n {
                    4 => f32::from_be_bytes(b.try_into().unwrap()) as f64,
                    8 => f64::from_be_bytes(b.try_into().unwrap()),
                    _ => return Err("binary plist real size".into()),
                })
            }
            0x3 => {
                let b = self.slice(at + 1, 8)?;
                Json::Num(f64::from_be_bytes(b.try_into().unwrap()))
            }
            0x4 => {
                let (len, start) = self.length(at, low)?;
                self.spend(len * 2)?;
                Json::Str(crate::codec::base64(self.slice(start, len)?))
            }
            0x5 => {
                let (len, start) = self.length(at, low)?;
                self.spend(len)?;
                Json::Str(String::from_utf8_lossy(self.slice(start, len)?).into_owned())
            }
            0x6 => {
                let (len, start) = self.length(at, low)?;
                self.spend(len * 3)?;
                let b = self.slice(
                    start,
                    len.checked_mul(2).ok_or("binary plist length overflow")?,
                )?;
                let units: Vec<u16> = b
                    .chunks(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Json::Str(String::from_utf16_lossy(&units))
            }
            0xa => {
                let (len, start) = self.length(at, low)?;
                let mut items = Vec::new();
                for i in 0..len {
                    let r = self.reference(start, i)?;
                    items.push(self.object(r, depth + 1)?);
                }
                Json::Arr(items)
            }
            0xd => {
                let (len, start) = self.length(at, low)?;
                let mut map = BTreeMap::new();
                for i in 0..len {
                    let k = self.reference(start, i)?;
                    let v = self.reference(start, len + i)?;
                    let key = match self.object(k, depth + 1)? {
                        Json::Str(s) => s,
                        _ => return Err("binary plist dict key is not a string".into()),
                    };
                    map.insert(key, self.object(v, depth + 1)?);
                }
                Json::Obj(map)
            }
            _ => return Err(format!("binary plist marker {marker:#x} is not supported")),
        })
    }
}

struct Xml<'a> {
    s: &'a str,
    i: usize,
    nodes: usize,
}
impl<'a> Xml<'a> {
    fn new(s: &'a str) -> Self {
        Self { s, i: 0, nodes: 0 }
    }
    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }
    /// Next tag, skipping text, comments, declarations and doctype.
    fn tag(&mut self) -> Result<&'a str, String> {
        loop {
            let open = self.rest().find('<').ok_or("XML plist ended early")?;
            self.i += open;
            if self.rest().starts_with("<!--") {
                let end = self.rest().find("-->").ok_or("unterminated comment")?;
                self.i += end + 3;
                continue;
            }
            let close = self.rest().find('>').ok_or("unterminated tag")?;
            let tag = &self.s[self.i + 1..self.i + close];
            self.i += close + 1;
            if tag.starts_with('?') || tag.starts_with('!') {
                continue;
            }
            return Ok(tag);
        }
    }
    fn text_until(&mut self, close: &str) -> Result<String, String> {
        let end = self
            .rest()
            .find(close)
            .ok_or_else(|| format!("missing {close}"))?;
        let raw = &self.s[self.i..self.i + end];
        self.i += end + close.len();
        Ok(raw
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"))
    }
    fn document(&mut self) -> Result<Json, String> {
        let tag = self.tag()?;
        if !tag.starts_with("plist") {
            return Err("XML plist has no <plist> element".into());
        }
        let first = self.tag()?;
        self.value(first, 0)
    }
    fn value(&mut self, tag: &str, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err("XML plist nests too deeply".into());
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(format!("XML plist has more than {MAX_NODES} values"));
        }
        let tag = tag.trim();
        Ok(match tag {
            "true/" => Json::Bool(true),
            "false/" => Json::Bool(false),
            "string/" | "dict/" | "array/" | "data/" => match tag {
                "dict/" => Json::obj(),
                "array/" => Json::Arr(vec![]),
                _ => Json::Str(String::new()),
            },
            "string" | "date" => Json::Str(self.text_until(&format!("</{tag}>"))?),
            "data" => Json::Str(self.text_until("</data>")?.split_whitespace().collect()),
            "integer" | "real" => {
                let t = self.text_until(&format!("</{tag}>"))?;
                Json::Num(t.trim().parse().map_err(|_| format!("bad <{tag}> {t:?}"))?)
            }
            "array" => {
                let mut items = Vec::new();
                loop {
                    let t = self.tag()?;
                    if t == "/array" {
                        break;
                    }
                    items.push(self.value(t, depth + 1)?);
                }
                Json::Arr(items)
            }
            "dict" => {
                let mut map = BTreeMap::new();
                loop {
                    let t = self.tag()?;
                    if t == "/dict" {
                        break;
                    }
                    if t != "key" {
                        return Err(format!("expected <key>, found <{t}>"));
                    }
                    let key = self.text_until("</key>")?;
                    let vt = self.tag()?;
                    map.insert(key, self.value(vt, depth + 1)?);
                }
                Json::Obj(map)
            }
            _ => return Err(format!("unsupported plist element <{tag}>")),
        })
    }
}

/// Write a binary plist. Numbers become integers when integral, reals otherwise.
pub fn write_binary(value: &Json) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::new();
    // First pass: flatten objects; references are fixed at 2 bytes (up to 65535 objects).
    fn add(v: &Json, objects: &mut Vec<Vec<u8>>) -> usize {
        let index = objects.len();
        objects.push(Vec::new());
        let header = |kind: u8, len: usize, out: &mut Vec<u8>| {
            if len < 15 {
                out.push(kind << 4 | len as u8);
            } else {
                out.push(kind << 4 | 0xf);
                out.push(0x13);
                out.extend((len as u64).to_be_bytes());
            }
        };
        let mut out = Vec::new();
        match v {
            Json::Null => out.push(0x00),
            Json::Bool(b) => out.push(if *b { 0x09 } else { 0x08 }),
            Json::Num(n) if n.fract() == 0.0 && n.abs() < 9.2e18 => {
                out.push(0x13);
                out.extend((*n as i64).to_be_bytes());
            }
            Json::Num(n) => {
                out.push(0x23);
                out.extend(n.to_be_bytes());
            }
            Json::Str(s) if s.is_ascii() => {
                header(0x5, s.len(), &mut out);
                out.extend(s.as_bytes());
            }
            Json::Str(s) => {
                let units: Vec<u16> = s.encode_utf16().collect();
                header(0x6, units.len(), &mut out);
                for u in units {
                    out.extend(u.to_be_bytes());
                }
            }
            Json::Arr(items) => {
                let refs: Vec<usize> = items.iter().map(|i| add(i, objects)).collect();
                header(0xa, refs.len(), &mut out);
                for r in refs {
                    out.extend((r as u16).to_be_bytes());
                }
            }
            Json::Obj(map) => {
                let keys: Vec<usize> = map
                    .keys()
                    .map(|k| add(&Json::Str(k.clone()), objects))
                    .collect();
                let vals: Vec<usize> = map.values().map(|v| add(v, objects)).collect();
                header(0xd, keys.len(), &mut out);
                for r in keys.into_iter().chain(vals) {
                    out.extend((r as u16).to_be_bytes());
                }
            }
        }
        objects[index] = out;
        index
    }
    add(value, &mut objects);
    let mut out = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    for o in &objects {
        offsets.push(out.len() as u64);
        out.extend(o);
    }
    let table = out.len() as u64;
    for o in &offsets {
        out.extend(o.to_be_bytes());
    }
    out.extend([0u8; 6]);
    out.extend([8u8, 2]);
    out.extend((objects.len() as u64).to_be_bytes());
    out.extend(0u64.to_be_bytes());
    out.extend(table.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>dev.sable.Demo &amp; co</string>
	<!-- comment -->
	<key>Flags</key>
	<array><true/><false/><integer>42</integer><real>1.5</real><string/></array>
	<key>Empty</key>
	<dict/>
</dict>
</plist>"#;
    #[test]
    fn xml_and_binary_agree() {
        let v = parse(XML.as_bytes()).unwrap();
        assert_eq!(v.str("CFBundleIdentifier"), Some("dev.sable.Demo & co"));
        assert_eq!(v.get("Flags").unwrap().as_array().len(), 5);
        let bin = write_binary(&v);
        assert_eq!(parse(&bin).unwrap(), v);
        assert!(parse(&bin[..bin.len() - 3]).is_err());
    }
}
