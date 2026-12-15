//! The error type for HTTP handlers, and its mapping to a status code and the stable JSON error shape.
//!
//! The UI branches on `code` and never parses `message`. Later milestones add a variant per failure and map it in
//! [`ApiError::status`] and [`ApiError::code`].

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    /// No API route matches the request.
    #[error("no such API route")]
    NotFound,
}

impl ApiError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
        }
    }

    /// The stable, machine-readable code. Clients branch on this value.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
        }
    }
}

/// The JSON body of every API error: `{ code, message, details? }`.
#[derive(Debug, Serialize)]
struct ErrorBody {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<serde_json::Value>,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            code: self.code(),
            message: self.to_string(),
            details: None,
        };
        (self.status(), Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_maps_to_404_and_a_stable_code() {
        assert_eq!(ApiError::NotFound.status(), StatusCode::NOT_FOUND);
        assert_eq!(ApiError::NotFound.code(), "not_found");
    }
}
