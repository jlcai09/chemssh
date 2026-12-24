use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub status_code: StatusCode,
    pub details: Option<Value>,
}

impl AppError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, status_code: StatusCode) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status_code,
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::BAD_REQUEST)
    }

    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::FORBIDDEN)
    }

    pub fn not_found(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::NOT_FOUND)
    }

    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::CONFLICT)
    }

    pub fn payload_too_large(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::PAYLOAD_TOO_LARGE)
    }

    pub fn unsupported_media_type(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::UNSUPPORTED_MEDIA_TYPE)
    }

    pub fn internal(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::INTERNAL_SERVER_ERROR)
    }

    pub fn to_payload(&self) -> Value {
        let mut error = serde_json::Map::new();
        error.insert("code".into(), Value::String(self.code.clone()));
        error.insert("message".into(), Value::String(self.message.clone()));
        if let Some(details) = &self.details {
            error.insert("details".into(), details.clone());
        }
        json!({
            "success": false,
            "error": Value::Object(error),
        })
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.status_code, Json(self.to_payload())).into_response()
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        match err.kind() {
            std::io::ErrorKind::NotFound => Self::not_found("FILE_NOT_FOUND", err.to_string()),
            std::io::ErrorKind::PermissionDenied => Self::forbidden("PERMISSION_DENIED", err.to_string()),
            std::io::ErrorKind::AlreadyExists => Self::conflict("ALREADY_EXISTS", err.to_string()),
            _ => Self::internal("IO_ERROR", err.to_string()),
        }
    }
}

impl From<strucio_core::StrucioError> for AppError {
    fn from(err: strucio_core::StrucioError) -> Self {
        match err {
            strucio_core::StrucioError::Io { source, .. } => Self::from(source),
            strucio_core::StrucioError::UnsupportedFormat { format, reason, .. } => {
                Self::unsupported_media_type("UNSUPPORTED_STRUCTURE", format!("{format}: {reason}"))
            }
            strucio_core::StrucioError::IndexOutOfBounds { index, len } => Self::not_found(
                "FRAME_INDEX_OUT_OF_RANGE",
                format!("Frame index is outside range: {index} (length {len})"),
            ),
            strucio_core::StrucioError::Cancelled => Self::new(
                "REQUEST_CANCELLED",
                "Request was cancelled",
                StatusCode::from_u16(499).unwrap_or(StatusCode::REQUEST_TIMEOUT),
            ),
            other => Self::bad_request("STRUCTURE_PARSE_FAILED", other.to_string()),
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;
