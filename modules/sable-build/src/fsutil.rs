//! File-system helpers: copying trees with symlinks intact, walking, and
//! running tools as processes with readable errors.
use sabled::error::ApiError;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn io(path: &Path) -> impl Fn(std::io::Error) -> ApiError + '_ {
    move |e| ApiError::internal(format!("{}: {e}", path.display()))
}

pub fn mkdirs(path: &Path) -> Result<(), ApiError> {
    std::fs::create_dir_all(path).map_err(io(path))
}

pub fn read(path: &Path) -> Result<Vec<u8>, ApiError> {
    std::fs::read(path).map_err(io(path))
}

pub fn read_text(path: &Path) -> Result<String, ApiError> {
    std::fs::read_to_string(path).map_err(io(path))
}

pub fn write(path: &Path, data: impl AsRef<[u8]>) -> Result<(), ApiError> {
    if let Some(dir) = path.parent() {
        mkdirs(dir)?;
    }
    std::fs::write(path, data).map_err(io(path))
}

/// Write only when the content differs, so timestamps stay stable.
pub fn write_if_changed(path: &Path, data: impl AsRef<[u8]>) -> Result<bool, ApiError> {
    if std::fs::read(path).is_ok_and(|old| old == data.as_ref()) {
        return Ok(false);
    }
    write(path, data)?;
    Ok(true)
}

pub fn remove(path: &Path) -> Result<(), ApiError> {
    match std::fs::symlink_metadata(path) {
        Err(_) => Ok(()),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path).map_err(io(path)),
        Ok(_) => std::fs::remove_file(path).map_err(io(path)),
    }
}

/// Copy a file or directory tree; symlinks are recreated, not followed.
/// `skip` sees each path relative to `from` and returns true to leave it out.
pub fn copy_tree(from: &Path, to: &Path, skip: &dyn Fn(&Path) -> bool) -> Result<u64, ApiError> {
    copy_inner(from, to, Path::new(""), skip)
}

fn copy_inner(
    from: &Path,
    to: &Path,
    rel: &Path,
    skip: &dyn Fn(&Path) -> bool,
) -> Result<u64, ApiError> {
    if !rel.as_os_str().is_empty() && skip(rel) {
        return Ok(0);
    }
    let meta = std::fs::symlink_metadata(from).map_err(io(from))?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from).map_err(io(from))?;
        remove(to)?;
        if let Some(dir) = to.parent() {
            mkdirs(dir)?;
        }
        std::os::unix::fs::symlink(&target, to).map_err(io(to))?;
        return Ok(0);
    }
    if meta.is_dir() {
        mkdirs(to)?;
        let mut total = 0;
        let mut entries: Vec<_> = std::fs::read_dir(from)
            .map_err(io(from))?
            .flatten()
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name();
            total += copy_inner(&from.join(&name), &to.join(&name), &rel.join(&name), skip)?;
        }
        return Ok(total);
    }
    if let Some(dir) = to.parent() {
        mkdirs(dir)?;
    }
    remove(to)?;
    std::fs::copy(from, to).map_err(io(from))
}

/// Every file under `dir` (not following symlinked directories), sorted.
pub fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(p),
                Ok(_) => out.push(p),
                Err(_) => {}
            }
        }
    }
    out.sort();
    out
}

pub fn ext(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Lexically normalise `a/./b/../c` to `a/c` (no file-system access).
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize(path)
    } else {
        normalize(&std::env::current_dir().unwrap_or_default().join(path))
    }
}

/// Newest modification time of any file under `path` (the path itself if a file).
pub fn newest_mtime(path: &Path) -> Option<std::time::SystemTime> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_file() {
        return meta.modified().ok();
    }
    walk_files(path)
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok()?.modified().ok())
        .max()
}

/// A tool invocation: echoes in verbose mode and turns failures into an
/// ApiError carrying the tool's own output.
pub struct Tool {
    pub cmd: Command,
    pub label: String,
}

impl Tool {
    pub fn new(program: impl AsRef<std::ffi::OsStr>, label: impl Into<String>) -> Tool {
        Tool {
            cmd: Command::new(program),
            label: label.into(),
        }
    }
    pub fn arg(mut self, a: impl AsRef<std::ffi::OsStr>) -> Self {
        self.cmd.arg(a);
        self
    }
    pub fn args<I, S>(mut self, a: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.cmd.args(a);
        self
    }
    pub fn env(mut self, k: impl AsRef<std::ffi::OsStr>, v: impl AsRef<std::ffi::OsStr>) -> Self {
        self.cmd.env(k, v);
        self
    }
    pub fn cwd(mut self, d: &Path) -> Self {
        self.cmd.current_dir(d);
        self
    }
    pub fn describe(&self) -> String {
        let mut s = self.cmd.get_program().to_string_lossy().into_owned();
        for a in self.cmd.get_args() {
            let a = a.to_string_lossy();
            if a.contains(' ') || a.is_empty() {
                s.push_str(&format!(" '{a}'"));
            } else {
                s.push(' ');
                s.push_str(&a);
            }
        }
        s
    }
    /// Run, capturing output; Ok(stdout) on success.
    pub fn run(mut self, verbose: bool) -> Result<String, ApiError> {
        if verbose {
            eprintln!("  $ {}", self.describe());
        }
        let out = self.cmd.stdin(Stdio::null()).output().map_err(|e| {
            ApiError::internal(format!(
                "{}: cannot run {:?}: {e}",
                self.label,
                self.cmd.get_program()
            ))
        })?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            let mut text = stderr.trim_end().to_string();
            if !stdout.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(stdout.trim_end());
            }
            return Err(ApiError::new(
                422,
                "build_failed",
                format!(
                    "{} failed ({}):\n{}",
                    self.label,
                    out.status,
                    errors_first(&text)
                ),
            ));
        }
        if verbose && !stderr.trim().is_empty() {
            eprintln!("{}", stderr.trim_end());
        }
        Ok(stdout)
    }
}

/// A tool's failure output with its errors first: each `error:` line with the
/// source excerpt after it (up to 40), then the tail of the output.
pub fn errors_first(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let is_error =
            l.contains(" error: ") || t.starts_with("error: ") || l.contains("fatal error:");
        if !is_error || t.starts_with('|') || t.starts_with('`') {
            continue;
        }
        if !seen.insert(l.trim().to_string()) {
            continue;
        }
        let end = (i + 6).min(lines.len());
        blocks.push(lines[i..end].join("\n"));
        if blocks.len() >= 40 {
            break;
        }
    }
    if blocks.is_empty() {
        return tail(text, 200);
    }
    format!(
        "{} error(s){}:\n{}\n\n--- last lines of the output ---\n{}",
        blocks.len(),
        if blocks.len() >= 40 {
            " (first 40)"
        } else {
            ""
        },
        blocks.join("\n\n"),
        tail(text, 20)
    )
}

/// The last `lines` lines of `text`.
pub fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    let mut s = String::new();
    if start > 0 {
        s.push_str(&format!("... ({start} earlier lines)\n"));
    }
    s.push_str(&all[start..].join("\n"));
    s
}

pub fn which(tool: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(tool))
        .find(|p| p.is_file())
}
