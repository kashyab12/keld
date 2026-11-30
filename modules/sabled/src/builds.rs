//! Build jobs for the viewer's "Run project": `sable build PATH` runs as a
//! child process (the build extension, docs/build.md) with its progress lines
//! kept as a live log; a successful build is then installed and launched
//! like `sable run`. Failures carry the compiler's errors with file and line.
//!
//!   POST /v1/builds {"path", "scheme"?, "configuration"?, "phone"?, "run"?: true}
//!   GET  /v1/builds | /v1/builds/{id} | /v1/builds/{id}/log[?follow=1]
use crate::daemon::Daemon;
use crate::error::ApiError;
use crate::json::Json;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

pub struct Job {
    pub id: String,
    pub path: String,
    /// Unix milliseconds when the job started (the viewer follows the newest).
    pub started: u64,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    phase: &'static str,
    log: Vec<String>,
    product: Option<Json>,
    run: Option<Json>,
    error: Option<Json>,
    diagnostics: Vec<Json>,
}

fn jobs() -> &'static Mutex<BTreeMap<String, Arc<Job>>> {
    static JOBS: OnceLock<Mutex<BTreeMap<String, Arc<Job>>>> = OnceLock::new();
    JOBS.get_or_init(Default::default)
}

impl Job {
    fn push(&self, line: impl Into<String>) {
        let mut s = self.state.lock().unwrap();
        s.log.push(line.into());
        if s.log.len() > 20_000 {
            s.log.drain(..1000);
        }
        self.changed.notify_all();
    }
    fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
        self.changed.notify_all();
    }
    pub fn done(&self) -> bool {
        matches!(self.state.lock().unwrap().phase, "done" | "failed")
    }
    pub fn json(&self) -> Json {
        let s = self.state.lock().unwrap();
        Json::obj()
            .set("id", self.id.as_str())
            .set("path", self.path.as_str())
            .set("started", self.started as f64)
            .set("state", s.phase)
            .set("log_lines", s.log.len())
            .set("product", s.product.clone())
            .set("run", s.run.clone())
            .set("error", s.error.clone())
            .set("diagnostics", Json::Arr(s.diagnostics.clone()))
    }
    /// Log lines from `from`, waiting up to `wait` for new ones; and whether the job is over.
    pub fn lines(&self, from: usize, wait: Duration) -> (Vec<String>, bool) {
        let mut s = self.state.lock().unwrap();
        if s.log.len() <= from && !matches!(s.phase, "done" | "failed") {
            s = self.changed.wait_timeout(s, wait).unwrap().0;
        }
        let over = matches!(s.phase, "done" | "failed");
        (
            s.log
                .get(from..)
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
            over,
        )
    }
}

pub fn get(id: &str) -> Result<Arc<Job>, ApiError> {
    jobs().lock().unwrap().get(id).cloned().ok_or_else(|| {
        ApiError::not_found(format!("no build {id:?}")).hint("GET /v1/builds lists them")
    })
}

pub fn list() -> Json {
    Json::Arr(jobs().lock().unwrap().values().map(|j| j.json()).collect())
}

/// Compiler diagnostics in `text`: "FILE:LINE:COL: error: MESSAGE" (swiftc,
/// clang, ld) and "FILE:LINE: error: ..." forms.
pub fn diagnostics(text: &str) -> Vec<Json> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((at, kind, msg)) = [": error: ", ": fatal error: ", ": warning: "]
            .iter()
            .find_map(|k| {
                line.find(k).map(|i| {
                    (
                        i,
                        k.trim().trim_end_matches(':').trim_start_matches(": "),
                        &line[i + k.len()..],
                    )
                })
            })
        else {
            continue;
        };
        let prefix = line[..at].trim_start_matches(|c: char| c == '[' || c.is_whitespace());
        let mut parts = prefix.rsplitn(3, ':');
        let (a, b, c) = (parts.next(), parts.next(), parts.next());
        let num = |s: Option<&str>| s.and_then(|v| v.trim().parse::<u64>().ok());
        let (file, line_no, col) = match (num(a), num(b), c) {
            (Some(col), Some(l), Some(f)) => (f, Some(l), Some(col)),
            (Some(l), None, _) => (
                prefix.rsplit_once(':').map_or(prefix, |x| x.0),
                Some(l),
                None,
            ),
            _ => (prefix, None, None),
        };
        if file.is_empty() || file.contains(' ') && !file.contains('/') {
            continue;
        }
        let d = Json::obj()
            .set(
                "severity",
                if kind.contains("warning") {
                    "warning"
                } else {
                    "error"
                },
            )
            .set("file", file)
            .set("line", line_no)
            .set("column", col)
            .set("message", msg.trim());
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// Start a build job; returns it at once (202).
pub fn start(d: &Arc<Daemon>, body: &Json) -> Result<Json, ApiError> {
    if crate::ext::for_command("build").is_none() {
        return Err(ApiError::new(
            501,
            "not_supported",
            "this sable has no build extension (`sable build`)",
        )
        .hint("build the app elsewhere and run it with `sable run MyApp.app`"));
    }
    let path = body
        .str("path")
        .ok_or_else(|| ApiError::invalid("path (the project on this host) is required"))?
        .to_string();
    if !std::path::Path::new(&path).exists() {
        return Err(
            ApiError::invalid(format!("{path}: no such project on this host")).hint(
                "give a directory, .xcworkspace, .xcodeproj or Package.swift on the Sable host",
            ),
        );
    }
    let id = crate::store::random_hex(4);
    let job = Arc::new(Job {
        id: id.clone(),
        path: path.clone(),
        started: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        state: Mutex::new(State {
            phase: "building",
            ..Default::default()
        }),
        changed: Condvar::new(),
    });
    jobs().lock().unwrap().insert(id, Arc::clone(&job));
    let mut args = vec![
        "build".to_string(),
        path,
        "--json".into(),
        "--progress".into(),
    ];
    for (k, flag) in [
        ("scheme", "--scheme"),
        ("configuration", "--configuration"),
        ("target", "--target"),
    ] {
        if let Some(v) = body.str(k) {
            args.push(flag.into());
            args.push(v.into());
        }
    }
    let run = body.bool("run").unwrap_or(true);
    let phone = body.str("phone").map(str::to_string);
    let (d, j) = (Arc::clone(d), Arc::clone(&job));
    std::thread::spawn(move || work(&d, &j, &args, run, phone.as_deref()));
    Ok(job.json())
}

fn work(d: &Arc<Daemon>, job: &Job, args: &[String], run: bool, phone: Option<&str>) {
    job.push(format!("$ sable {}", args.join(" ")));
    let exe = std::env::current_exe().unwrap_or_else(|_| "sable".into());
    let child = std::process::Command::new(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            job.push(format!("cannot start sable build: {e}"));
            job.set(|s| {
                s.phase = "failed";
                s.error = Some(ApiError::internal(e).json());
            });
            return;
        }
    };
    let stderr = child.stderr.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        job.push(line);
    }
    let _ = child.wait();
    let text = out.join().unwrap_or_default();
    let v = Json::parse(text.trim()).unwrap_or(Json::Null);
    if let Some(app) = v.str("app").map(str::to_string) {
        job.push(format!(
            "built {} in {}s: {app}",
            v.str("bundle_id").unwrap_or("?"),
            v.num("seconds").unwrap_or(0.0)
        ));
        job.set(|s| s.product = Some(v.clone()));
        if !run {
            job.set(|s| s.phase = "done");
            return;
        }
        job.set(|s| s.phase = "launching");
        job.push(format!(
            "installing and launching on {}",
            phone.unwrap_or("a phone")
        ));
        // No phone named: one on the imported iOS runtime of the build's SDK.
        let ios = phone
            .is_none()
            .then(|| {
                v.str("sdk")
                    .and_then(|s| crate::runtime::ios_for_sdk(&d.paths, s))
            })
            .flatten();
        match d.run_on(
            std::path::Path::new(&app),
            phone,
            None,
            None,
            ios.as_deref(),
        ) {
            Ok(r) => {
                job.push(format!(
                    "{} is running on {}",
                    v.str("bundle_id").unwrap_or("the app"),
                    r.get("device").and_then(|x| x.str("name")).unwrap_or("?")
                ));
                job.set(|s| {
                    s.run = Some(r);
                    s.phase = "done";
                });
            }
            Err(e) => {
                job.push(format!("launch failed: {}", e.message));
                job.set(|s| {
                    s.error = Some(e.json());
                    s.phase = "failed";
                });
            }
        }
        return;
    }
    // failed: the structured error, with the compiler's errors by file and line
    let err = v.get("error").cloned().unwrap_or_else(|| {
        Json::obj().set("code", "build_failed").set(
            "message",
            if text.trim().is_empty() {
                "sable build failed (see the log)"
            } else {
                text.trim()
            },
        )
    });
    let message = err.str("message").unwrap_or("").to_string();
    let log = job.state.lock().unwrap().log.join("\n");
    let mut diags = diagnostics(&message);
    for x in diagnostics(&log) {
        if !diags.contains(&x) {
            diags.push(x);
        }
    }
    diags.sort_by_key(|x| x.str("severity") != Some("error"));
    let first = diags.iter().find(|x| x.str("severity") == Some("error"));
    let hint = match first {
        Some(f) => format!(
            "fix {}{} first ({}), then Run again; later errors often follow from the first",
            f.str("file").unwrap_or("?"),
            f.num("line").map(|l| format!(":{l}")).unwrap_or_default(),
            f.str("message").unwrap_or("")
        ),
        None => err
            .str("hint")
            .unwrap_or("read the build log above; `sable build PATH -v` shows every command")
            .to_string(),
    };
    let err = match err {
        Json::Obj(mut m) => {
            m.insert("hint".into(), Json::from(hint));
            Json::Obj(m)
        }
        e => e,
    };
    // the compiler's output, so the live log shows the errors in context
    job.push("build failed:");
    for l in message.lines().take(60) {
        job.push(format!("  {l}"));
    }
    job.set(|s| {
        s.error = Some(Json::obj().set("error", err));
        s.diagnostics = diags;
        s.phase = "failed";
    });
}

/// Stream the job's log as plain text until it ends.
pub fn follow(job: &Job, stream: &mut std::net::TcpStream) {
    if crate::http::respond_stream(stream, 200, "text/plain; charset=utf-8").is_err() {
        return;
    }
    let mut at = 0;
    loop {
        let (lines, over) = job.lines(at, Duration::from_millis(500));
        at += lines.len();
        for l in lines {
            if stream.write_all(format!("{l}\n").as_bytes()).is_err() {
                return;
            }
        }
        let _ = stream.flush();
        if over && job.lines(at, Duration::ZERO).0.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_compiler_errors() {
        let d = diagnostics(
            "/work/App/ContentView.swift:12:9: error: cannot find 'Foo' in scope\n\
             /work/App/ContentView.swift:30:1: warning: unused variable 'x'\n\
             ld: error: undefined symbol: _main\nnoise line\n\
             /work/App/Info.plist:3: error: bad key",
        );
        assert_eq!(d.len(), 4, "{d:?}");
        assert_eq!(d[0].str("file"), Some("/work/App/ContentView.swift"));
        assert_eq!(
            (d[0].num("line"), d[0].num("column")),
            (Some(12.0), Some(9.0))
        );
        assert_eq!(d[0].str("message"), Some("cannot find 'Foo' in scope"));
        assert_eq!(d[1].str("severity"), Some("warning"));
        assert_eq!(d[3].str("file"), Some("/work/App/Info.plist"));
        assert_eq!(d[3].num("line"), Some(3.0));
    }
}
