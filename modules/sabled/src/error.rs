use crate::json::Json;

/// An API error: HTTP status, a stable machine code and a human message.
/// `not_supported` (501) means the capability exists in the API but the engine
/// cannot do it yet; it is never faked.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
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
    pub fn json(&self) -> Json {
        Json::obj().set(
            "error",
            Json::obj()
                .set("code", self.code)
                .set("message", self.message.as_str())
                .set("status", self.status),
        )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<String> for ApiError {
    fn from(s: String) -> Self {
        ApiError::internal(s)
    }
}
