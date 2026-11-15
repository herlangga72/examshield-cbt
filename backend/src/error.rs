//! Sanitized API error responses.

use std::fmt::Display;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use tracing::error;

/// Error body shape preserved from the existing API: `{message, code?}`.
#[derive(Debug, Serialize)]
struct ErrorBody<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

/// A client-safe API error.
///
/// Internal failures are logged with their real cause and exposed only as a
/// generic message so database or filesystem details never reach clients.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: &'static str,
    code: &'static str,
}

impl ApiError {
    pub fn new(status: StatusCode, message: &'static str, code: &'static str) -> Self {
        Self {
            status,
            message,
            code,
        }
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not found", "not_found")
    }

    pub fn not_ready() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service not ready",
            "not_ready",
        )
    }

    pub fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method not allowed",
            "method_not_allowed",
        )
    }

    /// Builds a sanitized 500 after logging the underlying cause.
    pub fn internal(context: &'static str, cause: impl Display) -> Self {
        error!(context, error = %cause, "internal error");
        Self::internal_message()
    }

    pub fn internal_message() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal server error",
            "internal_error",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            message: self.message,
            code: Some(self.code),
        };
        (self.status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_errors_do_not_expose_the_cause() {
        let error = ApiError::internal("test", "database password leaked here");
        let payload = serde_json::to_value(ErrorBody {
            message: error.message,
            code: Some(error.code),
        })
        .expect("json");
        assert_eq!(payload["code"], "internal_error");
        assert!(!payload.to_string().contains("password"));
    }
}
