//! A small XML DOM for the documents Xcode writes: storyboards, xibs,
//! schemes, workspace contents and Core Data models. Elements, attributes and
//! text; comments, processing instructions, CDATA and the five predefined plus
//! numeric entities. No DTDs or namespaces beyond keeping prefixed names.

#[derive(Clone, Debug, Default)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    pub text: String,
}

impl Element {
    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
    /// The first child with `key="..."` equal to `key` (storyboard convention).
    pub fn keyed(&self, name: &str, key: &str) -> Option<&Element> {
        self.children
            .iter()
            .find(|c| c.name == name && c.attr("key") == Some(key))
    }
    pub fn any_keyed(&self, key: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.attr("key") == Some(key))
    }
    /// Depth-first visit of every descendant (and self).
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Element)) {
        f(self);
        for c in &self.children {
            c.walk(f);
        }
    }
}

pub fn parse(text: &str) -> Result<Element, String> {
    let mut p = P {
        s: text.as_bytes(),
        i: 0,
    };
    p.misc()?;
    let root = p.element()?;
    Ok(root)
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn err(&self, m: &str) -> String {
        let line = self.s[..self.i.min(self.s.len())]
            .iter()
            .filter(|&&c| c == b'\n')
            .count()
            + 1;
        format!("XML line {line}: {m}")
    }
    fn starts(&self, t: &str) -> bool {
        self.s[self.i..].starts_with(t.as_bytes())
    }
    fn skip_until(&mut self, t: &str) -> Result<(), String> {
        let pos = self.s[self.i..]
            .windows(t.len())
            .position(|w| w == t.as_bytes())
            .ok_or_else(|| self.err(&format!("missing {t}")))?;
        self.i += pos + t.len();
        Ok(())
    }
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    /// Prolog: whitespace, <?...?>, <!-- -->, <!DOCTYPE ...>.
    fn misc(&mut self) -> Result<(), String> {
        loop {
            self.ws();
            if self.starts("<?") {
                self.skip_until("?>")?;
            } else if self.starts("<!--") {
                self.skip_until("-->")?;
            } else if self.starts("<!") {
                self.skip_until(">")?;
            } else {
                return Ok(());
            }
        }
    }
    fn name(&mut self) -> String {
        let start = self.i;
        while self.i < self.s.len()
            && !self.s[self.i].is_ascii_whitespace()
            && !b"/>=".contains(&self.s[self.i])
        {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
    }
    fn element(&mut self) -> Result<Element, String> {
        if !self.starts("<") {
            return Err(self.err("expected an element"));
        }
        self.i += 1;
        let mut e = Element {
            name: self.name(),
            ..Default::default()
        };
        loop {
            self.ws();
            if self.starts("/>") {
                self.i += 2;
                return Ok(e);
            }
            if self.starts(">") {
                self.i += 1;
                break;
            }
            let k = self.name();
            if k.is_empty() {
                return Err(self.err("bad attribute"));
            }
            self.ws();
            if !self.starts("=") {
                return Err(self.err(&format!("attribute {k} has no value")));
            }
            self.i += 1;
            self.ws();
            let q = *self.s.get(self.i).ok_or_else(|| self.err("eof"))?;
            if q != b'"' && q != b'\'' {
                return Err(self.err("unquoted attribute"));
            }
            self.i += 1;
            let start = self.i;
            while self.i < self.s.len() && self.s[self.i] != q {
                self.i += 1;
            }
            let raw = String::from_utf8_lossy(&self.s[start..self.i]).into_owned();
            self.i += 1;
            e.attrs.push((k, unescape(&raw)));
        }
        loop {
            if self.i >= self.s.len() {
                return Err(self.err(&format!("unterminated <{}>", e.name)));
            }
            if self.starts("</") {
                self.i += 2;
                let n = self.name();
                if n != e.name {
                    return Err(self.err(&format!("</{n}> closes <{}>", e.name)));
                }
                self.ws();
                self.i += 1;
                return Ok(e);
            } else if self.starts("<!--") {
                self.skip_until("-->")?;
            } else if self.starts("<![CDATA[") {
                self.i += 9;
                let start = self.i;
                self.skip_until("]]>")?;
                e.text
                    .push_str(&String::from_utf8_lossy(&self.s[start..self.i - 3]));
            } else if self.starts("<?") {
                self.skip_until("?>")?;
            } else if self.starts("<") {
                let c = self.element()?;
                e.children.push(c);
            } else {
                let start = self.i;
                while self.i < self.s.len() && self.s[self.i] != b'<' {
                    self.i += 1;
                }
                e.text
                    .push_str(&unescape(&String::from_utf8_lossy(&self.s[start..self.i])));
            }
        }
    }
}

pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let ent = &rest[1..end];
        let rep = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match rep {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_storyboard_like_xml() {
        let x = super::parse(
            "<?xml version=\"1.0\"?>\n<!-- c --><document a=\"1\"><scenes><scene sceneID=\"x\"><label text=\"a &amp; b&#10;\"/></scene></scenes><s>t&lt;</s></document>",
        )
        .unwrap();
        assert_eq!(x.name, "document");
        let label = &x.child("scenes").unwrap().children[0].children[0];
        assert_eq!(label.attr("text"), Some("a & b\n"));
        assert_eq!(x.child("s").unwrap().text, "t<");
    }
}
