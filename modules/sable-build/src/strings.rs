//! String Catalog compiler (.xcstrings → `<lang>.lproj/<Table>.strings` and
//! `.stringsdict`), the open replacement for Xcode's xcstringstool compile:
//! string units, plural and device variations, and `%#@name@` substitutions.
use crate::fsutil;
use crate::plistw::Plist;
use sabled::error::ApiError;
use sabled::json::Json;
use std::collections::BTreeMap;
use std::path::Path;

fn unit_value(j: &Json) -> Option<String> {
    j.get("stringUnit")
        .and_then(|u| u.str("value"))
        .map(str::to_string)
}

fn escape_strings(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

/// The printf conversion of the first format specifier (`%lld` → `lld`).
fn spec_of(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '%' && i + 1 < b.len() && b[i + 1] != '%' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_digit() || "$.-+ #'".contains(b[j])) {
                j += 1;
            }
            let start = j;
            while j < b.len() && "hlqLzjt".contains(b[j]) {
                j += 1;
            }
            if j < b.len() && "@dDiuUxXoOfeEgGcCsSpaAF".contains(b[j]) {
                return b[start..=j].iter().collect();
            }
        }
        i += 1;
    }
    "d".into()
}

/// A plural/device variation dict for .stringsdict: rule type + cases.
fn variation_dict(v: &Json, kind: &str) -> Option<Plist> {
    let cases = match v.get(kind) {
        Some(Json::Obj(m)) => m,
        _ => return None,
    };
    let mut d = Plist::dict();
    let mut spec = String::new();
    for (case, val) in cases {
        if let Some(text) = unit_value(val) {
            if spec.is_empty() {
                spec = spec_of(&text);
            }
            d.insert(case, Plist::Str(text));
        }
    }
    d.insert(
        "NSStringFormatSpecTypeKey",
        Plist::Str(
            if kind == "plural" {
                "NSStringPluralRuleType"
            } else {
                "NSStringDeviceSpecificRuleType"
            }
            .into(),
        ),
    );
    if kind == "plural" {
        d.insert("NSStringFormatValueTypeKey", Plist::Str(spec));
    }
    Some(d)
}

/// Compile one catalog into `bundle`; returns how many files were written.
pub fn compile_catalog(
    src: &Path,
    bundle: &Path,
    development_region: &str,
) -> Result<usize, ApiError> {
    let text = fsutil::read_text(src)?;
    let cat =
        Json::parse(&text).map_err(|e| ApiError::invalid(format!("{}: {e}", src.display())))?;
    let table = fsutil::stem(src);
    let source = cat
        .str("sourceLanguage")
        .unwrap_or(development_region)
        .to_string();
    let mut strings: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut dicts: BTreeMap<String, BTreeMap<String, Plist>> = BTreeMap::new();
    let Some(Json::Obj(entries)) = cat.get("strings") else {
        return Ok(0);
    };
    for (key, entry) in entries {
        if entry.bool("shouldTranslate") == Some(false) && entry.get("localizations").is_none() {
            strings
                .entry(source.clone())
                .or_default()
                .insert(key.clone(), key.clone());
            continue;
        }
        let locs = match entry.get("localizations") {
            Some(Json::Obj(m)) => m.clone(),
            _ => BTreeMap::new(),
        };
        if !locs.contains_key(&source) {
            strings
                .entry(source.clone())
                .or_default()
                .insert(key.clone(), key.clone());
        }
        for (lang, loc) in &locs {
            if let Some(v) = unit_value(loc)
                && loc.get("substitutions").is_none()
            {
                strings
                    .entry(lang.clone())
                    .or_default()
                    .insert(key.clone(), v);
                continue;
            }
            // Variations or substitutions: a .stringsdict entry.
            let mut d = Plist::dict();
            if let Some(vars) = loc.get("variations") {
                let kind = if vars.get("plural").is_some() {
                    "plural"
                } else {
                    "device"
                };
                if let Some(vd) = variation_dict(vars, kind) {
                    d.insert("NSStringLocalizedFormatKey", Plist::Str("%#@value@".into()));
                    d.insert("value", vd);
                }
            } else if let Some(v) = unit_value(loc) {
                d.insert("NSStringLocalizedFormatKey", Plist::Str(v));
            }
            if let Some(Json::Obj(subs)) = loc.get("substitutions") {
                for (name, sub) in subs {
                    if let Some(vars) = sub.get("variations")
                        && let Some(mut vd) = variation_dict(vars, "plural")
                    {
                        if let Some(spec) = sub.str("formatSpecifier") {
                            vd.insert("NSStringFormatValueTypeKey", Plist::Str(spec.into()));
                        }
                        d.insert(name, vd);
                    }
                }
            }
            if d.contains("NSStringLocalizedFormatKey") {
                dicts
                    .entry(lang.clone())
                    .or_default()
                    .insert(key.clone(), d);
            }
        }
    }
    let mut written = 0;
    for (lang, map) in &strings {
        let mut s = String::new();
        for (k, v) in map {
            s.push_str(&format!(
                "\"{}\" = \"{}\";\n",
                escape_strings(k),
                escape_strings(v)
            ));
        }
        fsutil::write_if_changed(&bundle.join(format!("{lang}.lproj/{table}.strings")), s)?;
        written += 1;
    }
    for (lang, map) in &dicts {
        let p = Plist::Dict(map.clone());
        fsutil::write_if_changed(
            &bundle.join(format!("{lang}.lproj/{table}.stringsdict")),
            p.to_xml(),
        )?;
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    #[test]
    fn compiles_units_and_plurals() {
        let dir = std::env::temp_dir().join(format!("sable-xcstrings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("Localizable.xcstrings");
        std::fs::write(&src, r#"{"sourceLanguage":"en","version":"1.0","strings":{
          "Hello":{"localizations":{"fr":{"stringUnit":{"state":"translated","value":"Bonjour"}}}},
          "%lld items":{"localizations":{"en":{"variations":{"plural":{"one":{"stringUnit":{"state":"translated","value":"%lld item"}},"other":{"stringUnit":{"state":"translated","value":"%lld items"}}}}}}}
        }}"#).unwrap();
        let out = dir.join("App.app");
        assert_eq!(super::compile_catalog(&src, &out, "en").unwrap(), 3);
        let en = std::fs::read_to_string(out.join("en.lproj/Localizable.strings")).unwrap();
        assert!(en.contains("\"Hello\" = \"Hello\";"));
        let fr = std::fs::read_to_string(out.join("fr.lproj/Localizable.strings")).unwrap();
        assert!(fr.contains("Bonjour"));
        let dict = std::fs::read_to_string(out.join("en.lproj/Localizable.stringsdict")).unwrap();
        assert!(dict.contains("NSStringPluralRuleType") && dict.contains("<string>lld</string>"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
