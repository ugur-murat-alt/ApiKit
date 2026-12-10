use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use orders_domain::DomainError;

pub struct Problem(pub StatusCode, pub &'static str, pub &'static str);

impl Problem {
    pub fn invalid() -> Self {
        Self(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            "Invalid request.",
        )
    }
    pub fn unavailable() -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "dependency_unavailable",
            "A required dependency is unavailable.",
        )
    }
    pub fn uncertain() -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "transaction_outcome_unknown",
            "The transaction outcome requires authoritative reconciliation.",
        )
    }
    pub fn conflict(code: &'static str) -> Self {
        Self(
            StatusCode::CONFLICT,
            code,
            "The request cannot be safely repeated.",
        )
    }
}
impl From<sqlx::Error> for Problem {
    fn from(_: sqlx::Error) -> Self {
        Self::unavailable()
    }
}
impl From<redis::RedisError> for Problem {
    fn from(_: redis::RedisError) -> Self {
        Self::unavailable()
    }
}
impl From<DomainError> for Problem {
    fn from(error: DomainError) -> Self {
        match error {
            DomainError::Invalid(_) => Self::invalid(),
            DomainError::NotFound => {
                Self(StatusCode::NOT_FOUND, "not_found", "Resource not found.")
            }
            DomainError::InsufficientStock => Self::conflict("insufficient_stock"),
            DomainError::IdempotencyConflict => Self::conflict("idempotency_conflict"),
            DomainError::Database => Self::unavailable(),
        }
    }
}
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let mut response = (
            self.0,
            Json(serde_json::json!({
                "type": "about:blank", "title": self.0.canonical_reason().unwrap_or("Error"),
                "status": self.0.as_u16(), "code": self.1, "detail": self.2,
            })),
        )
            .into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}
