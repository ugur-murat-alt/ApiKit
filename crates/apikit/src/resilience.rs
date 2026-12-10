//! Facade integration without implicit outbound middleware or retries.
pub use apikit_core::resilience::*;
pub use apikit_core::{OperationContext, OperationError};

impl crate::RequestContext {
    /// Preserve the existing request deadline and inherit its cancellation.
    pub fn operation_context(&self, cancellation: &crate::RequestCancellation) -> OperationContext {
        OperationContext::new(self.deadline.into(), cancellation.child_token())
    }
}

impl From<ResilienceError> for crate::ApiError {
    fn from(error: ResilienceError) -> Self {
        use axum::http::StatusCode;
        let (status, code, detail) = match error {
            ResilienceError::Operation(OperationError::Deadline)
            | ResilienceError::AttemptTimeout => (
                StatusCode::GATEWAY_TIMEOUT,
                "dependency_timeout",
                "Dependency deadline exceeded.",
            ),
            ResilienceError::Operation(OperationError::Cancelled) | ResilienceError::Closed => (
                StatusCode::SERVICE_UNAVAILABLE,
                "dependency_cancelled",
                "Dependency operation cancelled.",
            ),
            ResilienceError::Capacity => (
                StatusCode::SERVICE_UNAVAILABLE,
                "dependency_capacity",
                "Dependency capacity exhausted.",
            ),
            ResilienceError::CircuitOpen => (
                StatusCode::SERVICE_UNAVAILABLE,
                "dependency_circuit_open",
                "Dependency temporarily unavailable.",
            ),
            ResilienceError::Transient | ResilienceError::Permanent => (
                StatusCode::BAD_GATEWAY,
                "dependency_failed",
                "Dependency operation failed.",
            ),
            ResilienceError::InvalidPolicy | ResilienceError::UnknownDependency => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "dependency_configuration",
                "Dependency configuration invalid.",
            ),
        };
        crate::ApiError::new(status, code, detail)
    }
}
