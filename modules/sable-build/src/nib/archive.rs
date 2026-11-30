//! The binary NIBArchive format UIKit's UINibDecoder reads (`.nib` files in
//! iOS bundles and inside `.storyboardc`):
//!
//! ```text
//! "NIBArchive" u32 1 u32 10
//! u32 objectCount, objectsOffset, keyCount, keysOffset,
//!     valueCount, valuesOffset, classCount, classesOffset
//! objects: varint class, varint firstValue, varint valueCount
//! keys:    varint length, bytes
//! values:  varint key, u8 type, payload
//!          (0 i8, 1 i16, 2 i32, 3 i64, 4 false, 5 true, 6 f32, 7 f64,
//!           8 data: varint length + bytes, 9 nil, 10 object: u32)
//! classes: varint length (incl. NUL), varint 0, name, NUL
//! ```
//! Varints carry 7 bits per byte, least significant first, with the high
//! bit set on the last byte. Object 0 is the root (an NSObject whose keys
//! name the top-level objects, all objects and the connections).

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Int(i64),
    Bool(bool),
    F32(f32),
    F64(f64),
    Data(Vec<u8>),
    Nil,
    Obj(usize),
}

#[derive(Default)]
pub struct Archive {
    pub objects: Vec<(String, Vec<(String, Val)>)>,
}

pub type Id = usize;

impl Archive {
    pub fn new() -> Archive {
        let mut a = Archive::default();
        a.add("NSObject");
        a
    }

    pub fn add(&mut self, class: &str) -> Id {
        self.objects.push((class.to_string(), Vec::new()));
        self.objects.len() - 1
    }

    pub fn set(&mut self, id: Id, key: &str, v: Val) {
        self.objects[id].1.push((key.to_string(), v));
    }
    pub fn int(&mut self, id: Id, key: &str, v: i64) {
        self.set(id, key, Val::Int(v));
    }
    pub fn boolean(&mut self, id: Id, key: &str, v: bool) {
        self.set(id, key, Val::Bool(v));
    }
    pub fn f32(&mut self, id: Id, key: &str, v: f64) {
        self.set(id, key, Val::F32(v as f32));
    }
    pub fn f64(&mut self, id: Id, key: &str, v: f64) {
        self.set(id, key, Val::F64(v));
    }
    pub fn obj(&mut self, id: Id, key: &str, target: Id) {
        self.set(id, key, Val::Obj(target));
    }
    pub fn nil(&mut self, id: Id, key: &str) {
        self.set(id, key, Val::Nil);
    }
    pub fn has(&self, id: Id, key: &str) -> bool {
        self.objects[id].1.iter().any(|(k, _)| k == key)
    }
    pub fn class_of(&self, id: Id) -> &str {
        &self.objects[id].0
    }
    pub fn set_class(&mut self, id: Id, class: &str) {
        self.objects[id].0 = class.to_string();
    }

    /// Doubles packed as UIKit's geometry data: a 0x07 tag then f64s.
    pub fn doubles(&mut self, id: Id, key: &str, v: &[f64]) {
        let mut d = vec![7u8];
        for x in v {
            d.extend_from_slice(&x.to_le_bytes());
        }
        self.set(id, key, Val::Data(d));
    }

    pub fn string(&mut self, s: &str) -> Id {
        let id = self.add("NSString");
        self.set(id, "NS.bytes", Val::Data(s.as_bytes().to_vec()));
        id
    }
    pub fn str_key(&mut self, id: Id, key: &str, s: &str) {
        let v = self.string(s);
        self.obj(id, key, v);
    }

    /// A localizable string as ibtool emits it: value, key (`<object id>.<property>`), development value.
    pub fn localizable(&mut self, s: &str, key: &str) -> Id {
        let id = self.add("NSLocalizableString");
        self.set(id, "NS.bytes", Val::Data(s.as_bytes().to_vec()));
        let k = self.string(key);
        self.obj(id, "NSKey", k);
        let dev = self.string(s);
        self.obj(id, "NSDev", dev);
        id
    }

    pub fn array(&mut self, class: &str, items: &[Id]) -> Id {
        let id = self.add(class);
        self.boolean(id, "NSInlinedValue", true);
        for i in items {
            self.obj(id, "UINibEncoderEmptyKey", *i);
        }
        id
    }

    pub fn dict(&mut self, class: &str, pairs: &[(Id, Id)]) -> Id {
        let id = self.add(class);
        self.boolean(id, "NSInlinedValue", true);
        for (k, v) in pairs {
            self.obj(id, "UINibEncoderEmptyKey", *k);
            self.obj(id, "UINibEncoderEmptyKey", *v);
        }
        id
    }

    pub fn number_f64(&mut self, v: f64) -> Id {
        let id = self.add("NSNumber");
        self.f64(id, "NS.dblval", v);
        id
    }
    pub fn number_int(&mut self, v: i64) -> Id {
        let id = self.add("NSNumber");
        self.int(id, "NS.intval", v);
        id
    }
    pub fn number_bool(&mut self, v: bool) -> Id {
        let id = self.add("NSNumber");
        self.int(id, "NS.intval", v as i64);
        id
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut keys: Vec<String> = Vec::new();
        let mut key_index = std::collections::HashMap::new();
        let mut classes: Vec<String> = Vec::new();
        let mut class_index = std::collections::HashMap::new();
        let mut objects = Vec::new();
        let mut values = Vec::new();
        let mut nvalues = 0usize;
        for (class, vals) in &self.objects {
            let ci = *class_index.entry(class.clone()).or_insert_with(|| {
                classes.push(class.clone());
                classes.len() - 1
            });
            varint(&mut objects, ci);
            varint(&mut objects, nvalues);
            varint(&mut objects, vals.len());
            for (k, v) in vals {
                let ki = *key_index.entry(k.clone()).or_insert_with(|| {
                    keys.push(k.clone());
                    keys.len() - 1
                });
                varint(&mut values, ki);
                match v {
                    Val::Int(i) => {
                        if let Ok(x) = i8::try_from(*i) {
                            values.push(0);
                            values.push(x as u8);
                        } else if let Ok(x) = i16::try_from(*i) {
                            values.push(1);
                            values.extend_from_slice(&x.to_le_bytes());
                        } else if let Ok(x) = i32::try_from(*i) {
                            values.push(2);
                            values.extend_from_slice(&x.to_le_bytes());
                        } else {
                            values.push(3);
                            values.extend_from_slice(&i.to_le_bytes());
                        }
                    }
                    Val::Bool(false) => values.push(4),
                    Val::Bool(true) => values.push(5),
                    Val::F32(f) => {
                        values.push(6);
                        values.extend_from_slice(&f.to_le_bytes());
                    }
                    Val::F64(f) => {
                        values.push(7);
                        values.extend_from_slice(&f.to_le_bytes());
                    }
                    Val::Data(d) => {
                        values.push(8);
                        varint(&mut values, d.len());
                        values.extend_from_slice(d);
                    }
                    Val::Nil => values.push(9),
                    Val::Obj(o) => {
                        values.push(10);
                        values.extend_from_slice(&(*o as u32).to_le_bytes());
                    }
                }
                nvalues += 1;
            }
        }
        let mut key_bytes = Vec::new();
        for k in &keys {
            varint(&mut key_bytes, k.len());
            key_bytes.extend_from_slice(k.as_bytes());
        }
        let mut class_bytes = Vec::new();
        for c in &classes {
            varint(&mut class_bytes, c.len() + 1);
            varint(&mut class_bytes, 0);
            class_bytes.extend_from_slice(c.as_bytes());
            class_bytes.push(0);
        }
        let header = 10 + 4 * 10;
        let objects_off = header;
        let keys_off = objects_off + objects.len();
        let values_off = keys_off + key_bytes.len();
        let classes_off = values_off + values.len();
        let mut out = Vec::with_capacity(classes_off + class_bytes.len());
        out.extend_from_slice(b"NIBArchive");
        for v in [
            1,
            10,
            self.objects.len(),
            objects_off,
            keys.len(),
            keys_off,
            nvalues,
            values_off,
            classes.len(),
            classes_off,
        ] {
            out.extend_from_slice(&(v as u32).to_le_bytes());
        }
        out.extend_from_slice(&objects);
        out.extend_from_slice(&key_bytes);
        out.extend_from_slice(&values);
        out.extend_from_slice(&class_bytes);
        out
    }
}

fn varint(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b | 0x80);
            return;
        }
        out.push(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_and_varints() {
        let mut a = Archive::new();
        let s = a.string("x");
        a.obj(0, "UINibTopLevelObjectsKey", s);
        a.int(0, "Big", 300);
        let d = a.encode();
        assert_eq!(&d[..10], b"NIBArchive");
        assert_eq!(u32::from_le_bytes(d[18..22].try_into().unwrap()), 2);
        let mut v = Vec::new();
        varint(&mut v, 300);
        assert_eq!(v, vec![0x2c, 0x82]);
    }
}
