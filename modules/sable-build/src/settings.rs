//! Xcode build settings: layered definitions (defaults, project xcconfig,
//! project configuration, target xcconfig, target configuration, command
//! line), `$(inherited)`, conditional keys (`KEY[sdk=iphonesimulator*]`,
//! `[arch=arm64]`, `[config=Debug]`), and `$(VAR)` / `${VAR}` / `$(VAR:modifier)`
//! expansion with Xcode's modifiers.
use crate::fsutil;
use sabled::error::ApiError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One definition: the condition list (e.g. `sdk=iphonesimulator*`) and value.
#[derive(Clone, Debug)]
struct Def {
    conditions: Vec<(String, String)>,
    value: String,
}

#[derive(Clone, Debug, Default)]
pub struct Level {
    defs: BTreeMap<String, Vec<Def>>,
}

impl Level {
    pub fn new() -> Level {
        Level::default()
    }
    /// `key` may carry conditions: `OTHER_LDFLAGS[sdk=iphonesimulator*][arch=arm64]`.
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        let (name, conditions) = split_conditions(key);
        let defs = self.defs.entry(name).or_default();
        defs.retain(|d| d.conditions != conditions);
        defs.push(Def {
            conditions,
            value: value.into(),
        });
    }
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, String)>) -> Level {
        let mut l = Level::new();
        for (k, v) in pairs {
            l.set(k, v);
        }
        l
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.defs.keys()
    }
}

fn split_conditions(key: &str) -> (String, Vec<(String, String)>) {
    let Some(open) = key.find('[') else {
        return (key.trim().to_string(), Vec::new());
    };
    let name = key[..open].trim().to_string();
    let mut conds = Vec::new();
    for part in key[open..].split('[').filter(|p| !p.is_empty()) {
        let part = part.trim_end_matches(']');
        for c in part.split(',') {
            if let Some((k, v)) = c.split_once('=') {
                conds.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    (name, conds)
}

/// Shell-style glob with `*` and `?`, as Xcode matches condition values.
pub fn glob(pattern: &str, text: &str) -> bool {
    fn m(p: &[u8], t: &[u8]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some(b'*'), _) => m(&p[1..], t) || (!t.is_empty() && m(p, &t[1..])),
            (Some(b'?'), Some(_)) => m(&p[1..], &t[1..]),
            (Some(a), Some(b)) if a == b => m(&p[1..], &t[1..]),
            _ => false,
        }
    }
    m(pattern.as_bytes(), text.as_bytes())
}

/// The resolved environment of one target and configuration.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// Lowest priority first.
    levels: Vec<Level>,
    /// Values for condition keys: sdk, arch, config, variant.
    pub condition_values: BTreeMap<String, String>,
}

impl Settings {
    pub fn new(levels: Vec<Level>, sdk: &str, arch: &str, config: &str) -> Settings {
        let mut condition_values = BTreeMap::new();
        condition_values.insert("sdk".into(), sdk.into());
        condition_values.insert("arch".into(), arch.into());
        condition_values.insert("config".into(), config.into());
        condition_values.insert("variant".into(), "normal".into());
        Settings {
            levels,
            condition_values,
        }
    }

    pub fn push(&mut self, level: Level) {
        self.levels.push(level);
    }

    fn matches(&self, d: &Def) -> bool {
        d.conditions
            .iter()
            .all(|(k, pat)| self.condition_values.get(k).is_some_and(|v| glob(pat, v)))
    }

    /// The raw definition of `name` at or below `level` (index), most specific
    /// condition first. Returns the level index it was found at.
    fn raw(&self, name: &str, below: usize) -> Option<(usize, String)> {
        for i in (0..below).rev() {
            if let Some(defs) = self.levels[i].defs.get(name) {
                let best = defs
                    .iter()
                    .filter(|d| self.matches(d))
                    .max_by_key(|d| d.conditions.len());
                if let Some(d) = best {
                    return Some((i, d.value.clone()));
                }
            }
        }
        None
    }

    /// Every setting name defined at any level.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.levels.iter().flat_map(|l| l.keys().cloned()).collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn is_defined(&self, name: &str) -> bool {
        self.raw(name, self.levels.len()).is_some()
    }

    /// Fully expanded value of `name` ("" when undefined).
    pub fn get(&self, name: &str) -> String {
        self.eval(name, self.levels.len(), 0)
    }

    pub fn get_opt(&self, name: &str) -> Option<String> {
        self.is_defined(name).then(|| self.get(name))
    }

    pub fn bool(&self, name: &str) -> bool {
        matches!(
            self.get(name).trim().to_ascii_uppercase().as_str(),
            "YES" | "TRUE" | "1"
        )
    }

    /// Whitespace-separated list with shell-like quoting.
    pub fn list(&self, name: &str) -> Vec<String> {
        split_words(&self.get(name))
    }

    fn eval(&self, name: &str, below: usize, depth: usize) -> String {
        if depth > 64 {
            return String::new();
        }
        match self.raw(name, below) {
            Some((level, value)) => self.expand_at(&value, Some((name, level)), depth + 1),
            None => std::env::var(name)
                .ok()
                .filter(|_| ENV_PASSTHROUGH.contains(&name))
                .unwrap_or_default(),
        }
    }

    /// Expand `$(...)` references in `text` against the full settings.
    pub fn expand(&self, text: &str) -> String {
        self.expand_at(text, None, 0)
    }

    fn expand_at(&self, text: &str, ctx: Option<(&str, usize)>, depth: usize) -> String {
        let b = text.as_bytes();
        let mut out = String::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'$' && i + 1 < b.len() && (b[i + 1] == b'(' || b[i + 1] == b'{') {
                let close = if b[i + 1] == b'(' { b')' } else { b'}' };
                let open = b[i + 1];
                // find matching close, allowing nesting
                let mut level = 1;
                let mut j = i + 2;
                while j < b.len() {
                    if b[j] == open {
                        level += 1;
                    } else if b[j] == close {
                        level -= 1;
                        if level == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                if j >= b.len() {
                    out.push_str(&text[i..]);
                    break;
                }
                let inner = self.expand_at(&text[i + 2..j], ctx, depth + 1);
                out.push_str(&self.reference(&inner, ctx, depth));
                i = j + 1;
            } else if b[i] == b'$'
                && i + 1 < b.len()
                && (b[i + 1].is_ascii_uppercase() || b[i + 1] == b'_')
            {
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                    j += 1;
                }
                out.push_str(&self.reference(&text[i + 1..j], ctx, depth));
                i = j;
            } else {
                let ch = text[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    }

    fn reference(&self, inner: &str, ctx: Option<(&str, usize)>, depth: usize) -> String {
        let mut parts = inner.split(':');
        let name = parts.next().unwrap_or("").trim();
        let mut value = if name == "inherited" {
            match ctx {
                Some((n, level)) => self.eval(n, level, depth + 1),
                None => String::new(),
            }
        } else if ctx.is_some_and(|(n, _)| n == name) {
            // self-reference behaves like $(inherited)
            self.eval(name, ctx.unwrap().1, depth + 1)
        } else {
            self.eval(name, self.levels.len(), depth + 1)
        };
        for m in parts {
            value = modifier(m, &value);
        }
        value
    }
}

const ENV_PASSTHROUGH: &[&str] = &["HOME", "USER", "PATH"];

fn modifier(m: &str, v: &str) -> String {
    if let Some(d) = m.strip_prefix("default=") {
        return if v.is_empty() {
            d.to_string()
        } else {
            v.to_string()
        };
    }
    match m {
        "lower" => v.to_lowercase(),
        "upper" => v.to_uppercase(),
        "identifier" => v
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if c.is_ascii_alphanumeric() && !(i == 0 && c.is_ascii_digit()) || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
        "c99extidentifier" => c99ext(v),
        "rfc1034identifier" => v
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect(),
        "quote" => {
            if v.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\') {
                format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                v.to_string()
            }
        }
        "base" => fsutil::stem(Path::new(v)),
        "file" => fsutil::file_name(Path::new(v)),
        "dir" => Path::new(v)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        "suffix" => Path::new(v)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default(),
        "standardizepath" | "abspath" => fsutil::normalize(Path::new(v)).display().to_string(),
        _ => v.to_string(),
    }
}

/// `$(PRODUCT_NAME:c99extidentifier)`: the module name rule.
pub fn c99ext(v: &str) -> String {
    let mut s: String = v
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    s
}

/// Split a setting value into words, honouring "double" and 'single' quotes
/// and backslash escapes.
pub fn split_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut have = false;
    let mut chars = s.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                have = true;
            }
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    have = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if have || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if have || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Parse an .xcconfig file (with #include / #include?) into a Level.
pub fn read_xcconfig(path: &Path, level: &mut Level, depth: usize) -> Result<(), ApiError> {
    if depth > 16 {
        return Err(ApiError::invalid(format!(
            "{}: #include nesting too deep",
            path.display()
        )));
    }
    if !path.is_file() {
        // Usually a configuration file kept out of git (keys, team IDs) that
        // the project's README asks you to create from a template.
        let name = fsutil::file_name(path);
        let dir = path.parent().unwrap_or(Path::new("."));
        let template = std::fs::read_dir(dir).ok().and_then(|rd| {
            rd.flatten()
                .map(|e| fsutil::file_name(&e.path()))
                .find(|n| {
                    n != &name
                        && n.starts_with(name.trim_end_matches(".xcconfig"))
                        && n.contains(".xcconfig")
                })
        });
        let mut e = ApiError::new(
            422,
            "missing_xcconfig",
            format!(
                "the project uses the configuration file {}, which does not exist",
                path.display()
            ),
        );
        e = match template {
            Some(t) => e.hint(format!(
                "create it from {t} in the same folder (cp {t} {name}), as the project's README likely says, then build again"
            )),
            None => e.hint("projects usually keep it out of git; create it as the project's README describes, then build again"),
        };
        return Err(e);
    }
    let text = fsutil::read_text(path)?;
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    for raw in text.lines() {
        let line = strip_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#include") {
            let optional = rest.starts_with('?');
            let file = rest.trim_start_matches('?').trim().trim_matches('"');
            let p = if file.starts_with('/') {
                PathBuf::from(file)
            } else {
                dir.join(file)
            };
            // A missing required include gets read_xcconfig's own error and hint.
            if p.is_file() || !optional {
                read_xcconfig(&p, level, depth + 1)?;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            level.set(k.trim(), v.trim().trim_end_matches(';').trim().to_string());
        }
    }
    Ok(())
}

fn strip_comment(line: &str) -> &str {
    // `//` starts a comment unless it is inside quotes.
    let b = line.as_bytes();
    let mut quote = false;
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'"' {
            quote = !quote;
        } else if !quote && b[i] == b'/' && b[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherited_conditions_and_modifiers() {
        let mut d = Level::new();
        d.set("A", "base");
        d.set("TARGET_NAME", "My App");
        d.set("PRODUCT_NAME", "$(TARGET_NAME)");
        let mut p = Level::new();
        p.set("A", "$(inherited) proj");
        p.set("FLAGS", "-x");
        p.set("FLAGS[sdk=iphonesimulator*]", "$(inherited) -sim");
        p.set("FLAGS[sdk=iphoneos*]", "-device");
        let mut t = Level::new();
        t.set("A", "$(A) target");
        t.set("MOD", "$(PRODUCT_NAME:c99extidentifier)");
        t.set("BID", "com.x.$(PRODUCT_NAME:rfc1034identifier)");
        let s = Settings::new(vec![d, p, t], "iphonesimulator27.2", "arm64", "Debug");
        assert_eq!(s.get("A"), "base proj target");
        assert_eq!(s.get("FLAGS").trim(), "-sim");
        assert_eq!(s.get("MOD"), "My_App");
        assert_eq!(s.get("BID"), "com.x.My-App");
        assert_eq!(s.expand("${MOD}/$(UNDEFINED:default=x)"), "My_App/x");
        assert_eq!(split_words("a \"b c\" d\\ e"), vec!["a", "b c", "d e"]);
        assert!(glob("iphonesimulator*", "iphonesimulator27.2"));
    }
}
