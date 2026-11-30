//! OpenStep ("old-style") property lists, the syntax of project.pbxproj:
//! `{ key = value; }`, `( a, b, )`, quoted and bare strings, `<hex data>`,
//! and `/* */` / `//` comments. Values become [`Json`] (strings, arrays, dicts).
use sabled::json::Json;
use std::collections::BTreeMap;

pub fn parse(text: &str) -> Result<Json, String> {
    let mut p = P {
        s: text.as_bytes(),
        i: 0,
    };
    p.ws()?;
    let v = p.value()?;
    p.ws()?;
    if p.i < p.s.len() {
        return Err(p.err("trailing content"));
    }
    Ok(v)
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn err(&self, what: &str) -> String {
        let line = self.s[..self.i.min(self.s.len())]
            .iter()
            .filter(|&&c| c == b'\n')
            .count()
            + 1;
        format!("line {line}: {what}")
    }
    fn ws(&mut self) -> Result<(), String> {
        loop {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.s[self.i..].starts_with(b"/*") {
                let end = self.s[self.i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .ok_or_else(|| self.err("unterminated comment"))?;
                self.i += end + 4;
            } else if self.s[self.i..].starts_with(b"//") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1;
                }
            } else {
                return Ok(());
            }
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn expect(&mut self, c: u8) -> Result<(), String> {
        self.ws()?;
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            Err(self.err(&format!("expected '{}'", c as char)))
        }
    }
    fn value(&mut self) -> Result<Json, String> {
        self.ws()?;
        match self.peek() {
            Some(b'{') => {
                self.i += 1;
                let mut map = BTreeMap::new();
                loop {
                    self.ws()?;
                    if self.peek() == Some(b'}') {
                        self.i += 1;
                        return Ok(Json::Obj(map));
                    }
                    let k = self.string()?;
                    self.expect(b'=')?;
                    let v = self.value()?;
                    self.expect(b';')?;
                    map.insert(k, v);
                }
            }
            Some(b'(') => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws()?;
                    if self.peek() == Some(b')') {
                        self.i += 1;
                        return Ok(Json::Arr(items));
                    }
                    items.push(self.value()?);
                    self.ws()?;
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b')') => {}
                        _ => return Err(self.err("expected ',' or ')'")),
                    }
                }
            }
            Some(b'<') => {
                self.i += 1;
                let start = self.i;
                while self.peek().is_some_and(|c| c != b'>') {
                    self.i += 1;
                }
                let hex: String = String::from_utf8_lossy(&self.s[start..self.i])
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                self.i += 1;
                Ok(Json::Str(hex))
            }
            Some(_) => Ok(Json::Str(self.string()?)),
            None => Err(self.err("unexpected end")),
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.ws()?;
        match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.i += 1;
                let mut out: Vec<u8> = Vec::new();
                loop {
                    let c = self.peek().ok_or_else(|| self.err("unterminated string"))?;
                    self.i += 1;
                    if c == q {
                        break;
                    }
                    if c != b'\\' {
                        out.push(c);
                        continue;
                    }
                    let e = self.peek().ok_or_else(|| self.err("bad escape"))?;
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'a' => out.push(7),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'v' => out.push(11),
                        b'U' | b'u' => {
                            let hex = std::str::from_utf8(
                                &self.s[self.i..(self.i + 4).min(self.s.len())],
                            )
                            .unwrap_or("");
                            let cp = u32::from_str_radix(hex, 16)
                                .map_err(|_| self.err("bad \\U escape"))?;
                            self.i += 4;
                            let ch = char::from_u32(cp).unwrap_or('\u{fffd}');
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.i += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        other => out.push(other),
                    }
                }
                Ok(String::from_utf8_lossy(&out).into_owned())
            }
            Some(_) => {
                let start = self.i;
                while self.peek().is_some_and(|c| {
                    c.is_ascii_alphanumeric() || b"_$/:.-+".contains(&c) || c >= 0x80
                }) {
                    self.i += 1;
                }
                if start == self.i {
                    return Err(self.err(&format!("unexpected '{}'", self.s[self.i] as char)));
                }
                Ok(String::from_utf8_lossy(&self.s[start..self.i]).into_owned())
            }
            None => Err(self.err("unexpected end")),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_pbxproj_syntax() {
        let v = super::parse(
            "// !$*UTF8*$!\n{ archiveVersion = 1; objects = { AB12 /* x */ = { isa = PBXGroup; children = (A, \"b c\", ); name = \"q\\\"\\n\"; }; }; d = <0a 0b>; }",
        )
        .unwrap();
        let g = v.get("objects").unwrap().get("AB12").unwrap();
        assert_eq!(g.str("isa"), Some("PBXGroup"));
        assert_eq!(g.get("children").unwrap().as_array().len(), 2);
        assert_eq!(g.str("name"), Some("q\"\n"));
        assert_eq!(v.str("d"), Some("0a0b"));
    }
}
