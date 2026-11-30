//! Property-list values with real/integer/data distinctions, read from and
//! written to XML plists (bundles' Info.plist, CodeResources, entitlements,
//! storyboard Info.plist). Binary plists are read through `sabled::plist`.
use sabled::json::Json;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Plist {
    Str(String),
    Int(i64),
    Real(f64),
    Bool(bool),
    Data(Vec<u8>),
    Arr(Vec<Plist>),
    Dict(BTreeMap<String, Plist>),
}

impl Plist {
    pub fn dict() -> Plist {
        Plist::Dict(BTreeMap::new())
    }
    pub fn set(mut self, k: &str, v: impl Into<Plist>) -> Plist {
        self.insert(k, v.into());
        self
    }
    pub fn insert(&mut self, k: &str, v: Plist) {
        if let Plist::Dict(m) = self {
            m.insert(k.to_string(), v);
        }
    }
    pub fn get(&self, k: &str) -> Option<&Plist> {
        match self {
            Plist::Dict(m) => m.get(k),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, k: &str) -> Option<&mut Plist> {
        match self {
            Plist::Dict(m) => m.get_mut(k),
            _ => None,
        }
    }
    pub fn str(&self, k: &str) -> Option<&str> {
        match self.get(k) {
            Some(Plist::Str(s)) => Some(s),
            _ => None,
        }
    }
    pub fn contains(&self, k: &str) -> bool {
        self.get(k).is_some()
    }
    pub fn remove(&mut self, k: &str) -> Option<Plist> {
        match self {
            Plist::Dict(m) => m.remove(k),
            _ => None,
        }
    }

    pub fn from_json(j: &Json) -> Plist {
        match j {
            Json::Null => Plist::Str(String::new()),
            Json::Bool(b) => Plist::Bool(*b),
            Json::Num(n) if n.fract() == 0.0 && n.abs() < 9e15 => Plist::Int(*n as i64),
            Json::Num(n) => Plist::Real(*n),
            Json::Str(s) => Plist::Str(s.clone()),
            Json::Arr(a) => Plist::Arr(a.iter().map(Plist::from_json).collect()),
            Json::Obj(m) => Plist::Dict(
                m.iter()
                    .map(|(k, v)| (k.clone(), Plist::from_json(v)))
                    .collect(),
            ),
        }
    }

    /// Parse an XML or binary plist. Data and dates come back as strings
    /// (base64 and ISO text), which round-trip as strings.
    pub fn parse(data: &[u8]) -> Result<Plist, String> {
        sabled::plist::parse(data).map(|j| Plist::from_json(&j))
    }

    pub fn to_xml(&self) -> String {
        let mut s = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n",
        );
        self.write(&mut s, 0);
        s.push_str("</plist>\n");
        s
    }

    fn write(&self, s: &mut String, depth: usize) {
        let pad = "\t".repeat(depth);
        match self {
            Plist::Str(v) => s.push_str(&format!("{pad}<string>{}</string>\n", escape(v))),
            Plist::Int(v) => s.push_str(&format!("{pad}<integer>{v}</integer>\n")),
            Plist::Real(v) => s.push_str(&format!("{pad}<real>{v}</real>\n")),
            Plist::Bool(v) => {
                s.push_str(&format!("{pad}<{}/>\n", if *v { "true" } else { "false" }))
            }
            Plist::Data(d) => {
                s.push_str(&format!("{pad}<data>\n{pad}{}\n{pad}</data>\n", base64(d)))
            }
            Plist::Arr(a) if a.is_empty() => s.push_str(&format!("{pad}<array/>\n")),
            Plist::Arr(a) => {
                s.push_str(&format!("{pad}<array>\n"));
                for v in a {
                    v.write(s, depth + 1);
                }
                s.push_str(&format!("{pad}</array>\n"));
            }
            Plist::Dict(m) if m.is_empty() => s.push_str(&format!("{pad}<dict/>\n")),
            Plist::Dict(m) => {
                s.push_str(&format!("{pad}<dict>\n"));
                for (k, v) in m {
                    s.push_str(&format!("{pad}\t<key>{}</key>\n", escape(k)));
                    v.write(s, depth + 1);
                }
                s.push_str(&format!("{pad}</dict>\n"));
            }
        }
    }
}

impl Default for Plist {
    fn default() -> Self {
        Plist::dict()
    }
}

impl From<&str> for Plist {
    fn from(s: &str) -> Self {
        Plist::Str(s.to_string())
    }
}
impl From<String> for Plist {
    fn from(s: String) -> Self {
        Plist::Str(s)
    }
}
impl From<bool> for Plist {
    fn from(b: bool) -> Self {
        Plist::Bool(b)
    }
}
impl From<i64> for Plist {
    fn from(i: i64) -> Self {
        Plist::Int(i)
    }
}
impl From<Vec<Plist>> for Plist {
    fn from(a: Vec<Plist>) -> Self {
        Plist::Arr(a)
    }
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writes_and_reads_back() {
        let p = Plist::dict()
            .set("A", "x<y")
            .set("B", Plist::Int(2))
            .set("C", vec![Plist::Bool(true)])
            .set("D", Plist::Data(b"hi!".to_vec()));
        let xml = p.to_xml();
        assert!(xml.contains("<string>x&lt;y</string>") && xml.contains("aGkh"));
        let back = Plist::parse(xml.as_bytes()).unwrap();
        assert_eq!(back.str("A"), Some("x<y"));
        assert_eq!(back.get("B"), Some(&Plist::Int(2)));
    }
}
