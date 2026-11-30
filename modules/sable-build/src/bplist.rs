//! Binary property lists (`bplist00`) with keyed-archiver UIDs, for writing
//! NSKeyedArchiver archives such as compiled Core Data models.

#[derive(Clone, Debug, PartialEq)]
pub enum B {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(String),
    Data(Vec<u8>),
    Uid(u64),
    Arr(Vec<B>),
    /// Keys in insertion order.
    Dict(Vec<(String, B)>),
}

struct W {
    objects: Vec<Vec<u8>>,
}

fn int_bytes(v: u64) -> (u8, Vec<u8>) {
    if v <= 0xff {
        (0, vec![v as u8])
    } else if v <= 0xffff {
        (1, (v as u16).to_be_bytes().to_vec())
    } else if v <= 0xffff_ffff {
        (2, (v as u32).to_be_bytes().to_vec())
    } else {
        (3, v.to_be_bytes().to_vec())
    }
}

fn len_header(marker: u8, n: usize, out: &mut Vec<u8>) {
    if n < 15 {
        out.push(marker | n as u8);
    } else {
        out.push(marker | 0x0f);
        let (p, b) = int_bytes(n as u64);
        out.push(0x10 | p);
        out.extend(b);
    }
}

impl W {
    /// Reserve an object slot, returning its index.
    fn slot(&mut self) -> usize {
        self.objects.push(Vec::new());
        self.objects.len() - 1
    }

    fn add(&mut self, v: &B, refsize: usize) -> usize {
        let me = self.slot();
        let mut o = Vec::new();
        match v {
            B::Null => o.push(0x00),
            B::Bool(b) => o.push(if *b { 0x09 } else { 0x08 }),
            B::Int(i) => {
                if *i < 0 {
                    o.push(0x13);
                    o.extend(i.to_be_bytes());
                } else {
                    let (p, b) = int_bytes(*i as u64);
                    o.push(0x10 | p);
                    o.extend(b);
                }
            }
            B::Real(r) => {
                o.push(0x23);
                o.extend(r.to_be_bytes());
            }
            B::Str(s) => {
                if s.is_ascii() {
                    len_header(0x50, s.len(), &mut o);
                    o.extend(s.as_bytes());
                } else {
                    let u: Vec<u16> = s.encode_utf16().collect();
                    len_header(0x60, u.len(), &mut o);
                    for c in u {
                        o.extend(c.to_be_bytes());
                    }
                }
            }
            B::Data(d) => {
                len_header(0x40, d.len(), &mut o);
                o.extend(d);
            }
            B::Uid(u) => {
                let (_, b) = int_bytes(*u);
                o.push(0x80 | (b.len() as u8 - 1));
                o.extend(b);
            }
            B::Arr(a) => {
                let refs: Vec<usize> = a.iter().map(|x| self.add(x, refsize)).collect();
                len_header(0xa0, refs.len(), &mut o);
                for r in refs {
                    o.extend(&(r as u64).to_be_bytes()[8 - refsize..]);
                }
            }
            B::Dict(d) => {
                let keys: Vec<usize> = d
                    .iter()
                    .map(|(k, _)| self.add(&B::Str(k.clone()), refsize))
                    .collect();
                let vals: Vec<usize> = d.iter().map(|(_, v)| self.add(v, refsize)).collect();
                len_header(0xd0, keys.len(), &mut o);
                for r in keys.into_iter().chain(vals) {
                    o.extend(&(r as u64).to_be_bytes()[8 - refsize..]);
                }
            }
        }
        self.objects[me] = o;
        me
    }
}

fn count(v: &B) -> usize {
    1 + match v {
        B::Arr(a) => a.iter().map(count).sum(),
        B::Dict(d) => d.iter().map(|(_, v)| 1 + count(v)).sum(),
        _ => 0,
    }
}

pub fn write(root: &B) -> Vec<u8> {
    let n = count(root);
    let refsize = if n <= 0xff {
        1
    } else if n <= 0xffff {
        2
    } else {
        4
    };
    let mut w = W {
        objects: Vec::new(),
    };
    w.add(root, refsize);
    let mut out = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    for o in &w.objects {
        offsets.push(out.len());
        out.extend(o);
    }
    let table = out.len();
    let osize = if table <= 0xff {
        1
    } else if table <= 0xffff {
        2
    } else if table <= 0xffff_ffff {
        4
    } else {
        8
    };
    for o in &offsets {
        out.extend(&(*o as u64).to_be_bytes()[8 - osize..]);
    }
    out.extend([0u8; 6]);
    out.push(osize as u8);
    out.push(refsize as u8);
    out.extend((w.objects.len() as u64).to_be_bytes());
    out.extend(0u64.to_be_bytes());
    out.extend((table as u64).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readable_by_the_plist_parser() {
        let v = B::Dict(vec![
            ("a".into(), B::Int(300)),
            (
                "b".into(),
                B::Arr(vec![B::Str("x".into()), B::Bool(true), B::Real(1.5)]),
            ),
            (
                "long".into(),
                B::Str("a string longer than fifteen chars".into()),
            ),
        ]);
        let bytes = write(&v);
        let j = sabled::plist::parse(&bytes).unwrap();
        assert_eq!(j.num("a"), Some(300.0));
        assert_eq!(j.str("long"), Some("a string longer than fifteen chars"));
    }
}
