//! Minimal HTTP/1.1: one request per connection (`Connection: close`), bodies
//! by Content-Length. Enough for a local control API, MJPEG and WebSocket.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// Limits on what a client may send. Everything beyond them is refused with a
/// 4xx status before it costs memory or a thread for long.
pub mod limits {
    /// Request line and each header line, including CRLF.
    pub const LINE: usize = 8 * 1024;
    pub const HEADERS: usize = 64;
    pub const HEADER_BYTES: usize = 32 * 1024;
    /// Request line plus headers must arrive within this time.
    pub const HEADER_TIME: std::time::Duration = std::time::Duration::from_secs(10);
    /// Bodies held in memory (JSON, MCP).
    pub const BODY: usize = 1 << 20;
    /// App uploads (`.zip`/`.ipa` bodies) are spooled to disk up to this size.
    pub const UPLOAD: u64 = 4 << 30;
}

#[derive(Debug)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
}
fn bad(status: u16, message: impl Into<String>) -> HttpError {
    HttpError {
        status,
        message: message.into(),
    }
}

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// A large upload, spooled to this file (removed when the request drops).
    pub body_file: Option<std::path::PathBuf>,
    /// The peer connected over loopback (only loopback peers may name paths
    /// on the daemon's host).
    pub local_peer: bool,
}
impl Drop for Request {
    fn drop(&mut self) {
        if let Some(f) = &self.body_file {
            let _ = std::fs::remove_file(f);
        }
    }
}
impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
    pub fn q(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }
    /// A proxy passed this request on (it carries X-Forwarded-For, Forwarded
    /// or X-Forwarded-Proto, as Caddy, nginx and most fronts add).
    pub fn forwarded(&self) -> bool {
        ["x-forwarded-for", "forwarded", "x-forwarded-proto"]
            .iter()
            .any(|h| self.headers.contains_key(*h))
    }
    /// One cookie's value from the Cookie header.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.header("cookie")?
            .split(';')
            .filter_map(|c| c.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn read_line<R: BufRead>(r: &mut R, what: &str) -> Result<String, HttpError> {
    let mut buf = Vec::new();
    r.take(limits::LINE as u64 + 1)
        .read_until(b'\n', &mut buf)
        .map_err(|e| bad(408, format!("reading {what}: {e}")))?;
    if buf.len() > limits::LINE {
        return Err(bad(
            431,
            format!("{what} longer than {} bytes", limits::LINE),
        ));
    }
    if !buf.ends_with(b"\n") {
        return Err(bad(400, format!("connection closed inside {what}")));
    }
    buf.pop();
    if buf.ends_with(b"\r") {
        buf.pop();
    }
    String::from_utf8(buf).map_err(|_| bad(400, format!("{what} is not UTF-8")))
}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Parse a request head (and an in-memory body) from `r`. `spool` is where a
/// large upload body goes; without it, bodies over `limits::BODY` are refused.
pub fn parse_request<R: BufRead>(
    r: &mut R,
    spool: Option<&std::path::Path>,
    deadline: Option<std::time::Instant>,
) -> Result<Request, HttpError> {
    let late = || deadline.is_some_and(|d| std::time::Instant::now() > d);
    let line = read_line(r, "request line")?;
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next(), parts.next(), parts.next());
    let (Some(method), Some(target), Some(version), None) = (method, target, version, parts.next())
    else {
        return Err(bad(400, "malformed request line"));
    };
    if !is_token(method) || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(bad(400, "malformed method"));
    }
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err(bad(505, "only HTTP/1.0 and HTTP/1.1 are supported"));
    }
    if !target.starts_with('/') || target.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(bad(400, "request target must be an absolute path"));
    }
    let mut headers = BTreeMap::new();
    let mut total = line.len();
    loop {
        if late() {
            return Err(bad(408, "request headers took too long"));
        }
        let h = read_line(r, "header")?;
        if h.is_empty() {
            break;
        }
        total += h.len();
        if headers.len() >= limits::HEADERS || total > limits::HEADER_BYTES {
            return Err(bad(431, "too many or too large headers"));
        }
        if h.starts_with([' ', '\t']) {
            return Err(bad(400, "folded headers are not accepted"));
        }
        let (k, v) = h
            .split_once(':')
            .ok_or_else(|| bad(400, "header without a colon"))?;
        if !is_token(k) {
            return Err(bad(400, "malformed header name"));
        }
        let k = k.to_ascii_lowercase();
        let v = v.trim().to_string();
        if headers.contains_key(&k)
            && matches!(
                k.as_str(),
                "content-length" | "authorization" | "host" | "content-type"
            )
        {
            return Err(bad(400, format!("duplicate {k} header")));
        }
        headers.insert(k, v);
    }
    if headers.contains_key("transfer-encoding") {
        return Err(bad(
            411,
            "chunked request bodies are not accepted: send Content-Length",
        ));
    }
    let (path, query_text) = target.split_once('?').unwrap_or((target, ""));
    let mut query = BTreeMap::new();
    for pair in query_text.split('&').filter(|p| !p.is_empty()).take(64) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(k), percent_decode(v));
    }
    let length: u64 = match headers.get("content-length") {
        None => 0,
        Some(v) if !v.is_empty() && v.len() <= 19 && v.bytes().all(|b| b.is_ascii_digit()) => {
            v.parse().map_err(|_| bad(400, "bad Content-Length"))?
        }
        Some(_) => return Err(bad(400, "bad Content-Length")),
    };
    let mut req = Request {
        method: method.to_string(),
        path: path.to_string(),
        query,
        headers,
        body: Vec::new(),
        body_file: None,
        local_peer: false,
    };
    if length as usize <= limits::BODY && length <= limits::BODY as u64 {
        let mut body = vec![0u8; length as usize];
        r.read_exact(&mut body)
            .map_err(|e| bad(400, format!("reading the body: {e}")))?;
        req.body = body;
    } else {
        let Some(dir) = spool else {
            return Err(bad(
                413,
                format!("request body over {} bytes", limits::BODY),
            ));
        };
        if length > limits::UPLOAD {
            return Err(bad(413, format!("upload over {} bytes", limits::UPLOAD)));
        }
        std::fs::create_dir_all(dir).map_err(|e| bad(500, e.to_string()))?;
        let file = dir.join(format!("upload-{}", crate::store::random_hex(8)));
        let mut out = std::fs::File::create(&file).map_err(|e| bad(500, e.to_string()))?;
        req.body_file = Some(file);
        let copied = std::io::copy(&mut r.take(length), &mut out)
            .map_err(|e| bad(400, format!("reading the upload: {e}")))?;
        if copied != length {
            return Err(bad(400, "connection closed inside the upload"));
        }
    }
    Ok(req)
}

/// Read one request from a client socket with the header deadline applied.
pub fn read_request(
    stream: &TcpStream,
    spool: Option<&std::path::Path>,
) -> Result<Request, HttpError> {
    let _ = stream.set_read_timeout(Some(limits::HEADER_TIME));
    let mut reader = BufReader::new(stream);
    let deadline = std::time::Instant::now() + limits::HEADER_TIME;
    let mut req = parse_request(&mut reader, spool, Some(deadline))?;
    // A request a proxy forwarded (the image's TLS front on the same host) comes
    // from loopback but on behalf of a remote client: it is not local.
    req.local_peer = !req.forwarded()
        && stream
            .peer_addr()
            .map(|a| a.ip().is_loopback())
            .unwrap_or(false);
    Ok(req)
}

pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        408 => "Request Timeout",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        505 => "HTTP Version Not Supported",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

pub fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        reason(status),
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// Start a response with no length; the body runs until the connection closes.
pub fn respond_stream(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        reason(status)
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

pub struct ClientResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub reader: BufReader<TcpStream>,
}
impl ClientResponse {
    pub fn body(mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        self.reader
            .read_to_end(&mut out)
            .map_err(|e| e.to_string())?;
        Ok(out)
    }
}

/// One request to `addr` (host:port). The response body is left in `reader`.
pub fn request(
    addr: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
    token: Option<&str>,
    timeout: Option<std::time::Duration>,
) -> Result<ClientResponse, String> {
    let stream = TcpStream::connect(addr).map_err(|e| format!("connect {addr}: {e}"))?;
    stream
        .set_read_timeout(timeout)
        .map_err(|e| e.to_string())?;
    let mut w = stream.try_clone().map_err(|e| e.to_string())?;
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !body.is_empty() {
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    if let Some(t) = token {
        head.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    head.push_str("\r\n");
    w.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    w.write_all(body).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad HTTP status line from {addr}: {line:?}"))?;
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).map_err(|e| e.to_string())?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok(ClientResponse {
        status,
        headers,
        reader,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percent() {
        assert_eq!(percent_decode("a%20b+c%2F"), "a b c/");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_encode("dev.sable/x y"), "dev.sable%2Fx%20y");
    }
}
