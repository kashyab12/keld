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
fn spec_of(s: &str) -> Option<String> {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '%' && b.get(i + 1) == Some(&'%') {
            i += 2;
            continue;
        }
        if b[i] == '%' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_digit() || "$.-+ #'".contains(b[j])) {
                j += 1;
            }
            let start = j;
            while j < b.len() && "hlqLzjt".contains(b[j]) {
                j += 1;
            }
            if j < b.len() && "@dDiuUxXoOfeEgGcCsSpaAF".contains(b[j]) {
                return Some(b[start..=j].iter().collect());
            }
        }
        i += 1;
    }
    None
}

fn plural_rule(variations: &Json, format_specifier: Option<&str>) -> Option<Plist> {
    let Json::Obj(cases) = variations.get("plural")? else {
        return None;
    };
    let mut rule = Plist::dict();
    let mut spec = format_specifier.map(str::to_owned);
    for (case, value) in cases {
        if let Some(text) = unit_value(value) {
            spec = spec.or_else(|| spec_of(&text));
            rule.insert(case, Plist::Str(text));
        }
    }
    rule.insert("NSStringFormatSpecTypeKey", "NSStringPluralRuleType".into());
    rule.insert(
        "NSStringFormatValueTypeKey",
        spec.unwrap_or_else(|| "d".into()).into(),
    );
    Some(rule)
}

/// Compile a string unit or plural format, including a device-specific one.
fn localized_value(loc: &Json) -> Option<Plist> {
    if let Some(rule) = loc.get("variations").and_then(|v| plural_rule(v, None)) {
        return Some(
            Plist::dict()
                .set("NSStringLocalizedFormatKey", "%#@value@")
                .set("value", rule),
        );
    }
    let mut format = unit_value(loc)?;
    let Some(Json::Obj(subs)) = loc.get("substitutions") else {
        return Some(Plist::Str(format));
    };
    let mut entry = Plist::dict();
    for (name, sub) in subs {
        if let Some(rule) = sub
            .get("variations")
            .and_then(|v| plural_rule(v, sub.str("formatSpecifier")))
        {
            if let Some(index) = sub.num("argNum") {
                format = format.replace(&format!("%#@{name}@"), &format!("%{index}$#@{name}@"));
            }
            entry.insert(name, rule);
        }
    }
    Some(entry.set("NSStringLocalizedFormatKey", format))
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
            let value = if let Some(Json::Obj(devices)) =
                loc.get("variations").and_then(|v| v.get("device"))
            {
                // Foundation selects the device at lookup, before the caller formats any arguments.
                let mut overrides = Plist::dict();
                for (device, variant) in devices {
                    if device == "other" {
                        if let Some(fallback) = unit_value(variant) {
                            strings
                                .entry(lang.clone())
                                .or_default()
                                .insert(key.clone(), fallback);
                        }
                    } else if let Some(value) = localized_value(variant) {
                        overrides.insert(device, value);
                    }
                }
                Some(Plist::dict().set("NSStringDeviceSpecificRuleType", overrides))
            } else {
                localized_value(loc)
            };
            match value {
                Some(Plist::Str(text)) => {
                    strings
                        .entry(lang.clone())
                        .or_default()
                        .insert(key.clone(), text);
                }
                Some(rule) => {
                    dicts
                        .entry(lang.clone())
                        .or_default()
                        .insert(key.clone(), rule);
                }
                None => {}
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
          "Account":{"localizations":{"en":{"variations":{"device":{
            "other":{"stringUnit":{"value":"On My Device"}},
            "iphone":{"stringUnit":{"value":"On My iPhone"}},
            "ipad":{"variations":{"plural":{"one":{"stringUnit":{"value":"One tablet"}},"other":{"stringUnit":{"value":"%lld tablets"}}}}}
          }}}}},
          "%lld items":{"localizations":{"en":{"variations":{"plural":{"one":{"stringUnit":{"state":"translated","value":"One item"}},"other":{"stringUnit":{"state":"translated","value":"%lld items"}}}}}}}
        }}"#).unwrap();
        let out = dir.join("App.app");
        assert_eq!(super::compile_catalog(&src, &out, "en").unwrap(), 3);
        let en = std::fs::read_to_string(out.join("en.lproj/Localizable.strings")).unwrap();
        assert!(en.contains("\"Hello\" = \"Hello\";"));
        let fr = std::fs::read_to_string(out.join("fr.lproj/Localizable.strings")).unwrap();
        assert!(fr.contains("Bonjour"));
        let dict = std::fs::read_to_string(out.join("en.lproj/Localizable.stringsdict")).unwrap();
        assert!(dict.contains("NSStringPluralRuleType") && dict.contains("<string>lld</string>"));
        assert!(en.contains("\"Account\" = \"On My Device\";"));
        let rules = super::Plist::parse(dict.as_bytes()).unwrap();
        let account = rules.get("Account").unwrap();
        assert!(!account.contains("NSStringLocalizedFormatKey"));
        let overrides = account.get("NSStringDeviceSpecificRuleType").unwrap();
        assert_eq!(overrides.str("iphone"), Some("On My iPhone"));
        assert!(!overrides.contains("other"));
        assert_eq!(
            overrides
                .get("ipad")
                .unwrap()
                .get("value")
                .unwrap()
                .str("NSStringFormatValueTypeKey"),
            Some("lld")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
