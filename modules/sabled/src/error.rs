use crate::json::Json;

/// An API error: HTTP status, a stable machine code and a human message.
/// `not_supported` (501) means the capability exists in the API but the engine
/// cannot do it yet; it is never faked.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    /// What to do next, for people and agents.
    pub hint: Option<String>,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            hint: None,
        }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new(404, "not_found", m)
    }
    pub fn invalid(m: impl Into<String>) -> Self {
        Self::new(400, "invalid_argument", m)
    }
    pub fn conflict(m: impl Into<String>) -> Self {
        Self::new(409, "conflict", m)
    }
    pub fn not_supported(m: impl Into<String>) -> Self {
        Self::new(501, "not_supported", m)
    }
    pub fn app_failed(m: impl Into<String>) -> Self {
        Self::new(422, "app_failed", m)
    }
    pub fn internal(m: impl std::fmt::Display) -> Self {
        Self::new(500, "internal", m.to_string())
    }
    /// The hint to show: the specific one, else the default for the code.
    pub fn effective_hint(&self) -> Option<String> {
        self.hint
            .clone()
            .or_else(|| default_hint(self.code).map(str::to_string))
    }
    pub fn json(&self) -> Json {
        Json::obj().set(
            "error",
            Json::obj()
                .set("code", self.code)
                .set("message", self.message.as_str())
                .set("hint", self.effective_hint())
                .set("status", self.status),
        )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(h) = &self.effective_hint() {
            write!(f, "\nhint: {h}")?;
        }
        Ok(())
    }
}

impl From<String> for ApiError {
    fn from(s: String) -> Self {
        ApiError::internal(s)
    }
}

/// What to do next, per error code, when the error site gave no specific hint.
pub fn default_hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "not_found" => {
            "list what exists: `sable device ls`, `sable app ls`, `sable runtime ls` (MCP: list_phones, list_apps, list_devices)"
        }
        "no_app" => {
            "launch an app first: `sable app launch BUNDLE_ID` (MCP: launch_app), or try `sable demo`"
        }
        "no_frame" => {
            "the app has not drawn yet: retry in a moment; if it persists, read `sable logs` (MCP: get_logs)"
        }
        "app_failed" => {
            "read `sable logs` (MCP: get_logs): the app's own errors (a Swift fatal error, an exception) mean the app needs fixing; on the built-in sable-profile runtime only apps written against Sable's UIKit subset run, others need an imported iOS runtime (`sable docs real-apps`)"
        }
        "not_supported" => {
            "this runtime cannot do it yet, and retrying will not help: `sable device ls --json` (MCP: list_phones) shows each phone's capabilities; `sable docs support-matrix` has the full table"
        }
        "runtime_not_ready" => "`sable runtime ls` says what is missing",
        "license_not_accepted" => {
            "read the notice, then re-run with --accept-apple-license (API: \"accept_apple_license\": true); it is recorded once"
        }
        "daemon_unavailable" => {
            "the CLI starts sabled itself for local addresses; run `sable daemon` in a terminal to see why it does not start (its log: $SABLE_HOME/sabled.log). For a remote daemon check SABLE_ADDR and SABLE_TOKEN"
        }
        "missing_tool" => "install the tool named above, then retry",
        "invalid_argument" => {
            "check the arguments: coordinates are numbers in points inside the screen (list_phones shows its size); `sable help` and MCP tools/list describe every parameter"
        }
        "too_large" | "bad_request" => "`sable docs security` lists the request limits",
        _ => return None,
    })
}

/// Every code the API uses, so a client can rebuild an error from a reply.
pub const CODES: &[&str] = &[
    "not_found",
    "invalid_argument",
    "bad_request",
    "conflict",
    "not_supported",
    "app_failed",
    "internal",
    "unauthorized",
    "forbidden",
    "no_app",
    "no_frame",
    "runtime_not_ready",
    "license_not_accepted",
    "too_large",
    "missing_tool",
    "copy_failed",
    "busy",
    "daemon_unavailable",
    "daemon_not_started",
    "insecure_bind",
];

impl ApiError {
    /// Rebuild an error from an HTTP error reply (`{"error": {...}}`).
    pub fn from_reply(status: u16, body: &[u8]) -> ApiError {
        let text = String::from_utf8_lossy(body);
        let v = Json::parse(&text).unwrap_or_else(|_| Json::obj());
        let e = v.get("error").cloned().unwrap_or_else(Json::obj);
        let code = e
            .str("code")
            .and_then(|c| CODES.iter().find(|k| **k == c).copied())
            .unwrap_or("error");
        let mut err = ApiError::new(
            status,
            code,
            e.str("message").unwrap_or(text.trim()).to_string(),
        );
        if let Some(h) = e.str("hint") {
            err = err.hint(h);
        }
        err
    }
}
