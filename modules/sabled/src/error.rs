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
            "read `sable logs` (MCP: get_logs). The built-in sable-profile runtime implements only Sable's UIKit subset (FirstFrame); other apps need an imported iOS runtime on Linux arm64, see docs/support-matrix.md"
        }
        "not_supported" => {
            "this runtime cannot do it yet, and retrying will not help: `sable device ls --json` (MCP: list_phones) shows each phone's capabilities; docs/support-matrix.md has the full table"
        }
        "runtime_not_ready" => "`sable runtime ls` says what is missing",
        "license_not_accepted" => {
            "read the notice, then re-run with --accept-apple-license (API: \"accept_apple_license\": true); it is recorded once"
        }
        "daemon_unavailable" => {
            "the CLI starts sabled itself for local addresses; run `sable daemon` in a terminal to see why it does not start (its log: $SABLE_HOME/sabled.log). For a remote daemon check SABLE_ADDR and SABLE_TOKEN"
        }
        "missing_tool" => "install the tool named above, then retry",
        "too_large" | "bad_request" => "see docs/api.md for the request limits",
        _ => return None,
    })
}
