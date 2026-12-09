use crate::{ApiError, ApiResult, TraceCapture};
use axum::{
    extract::{FromRequest, Request},
    Json,
};
use serde::de::DeserializeOwned;

/// Validation is explicit: the library cannot infer application business rules.
pub trait Validate {
    fn validate(&self) -> ApiResult<()>;
}

pub struct ValidatedJson<T>(pub T);

impl<T, S> FromRequest<S> for ValidatedJson<T>
where
    T: DeserializeOwned + Validate + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> ApiResult<Self> {
        let trace = request.extensions().get::<TraceCapture>().cloned();
        if let Some(t) = &trace {
            t.record("validation_json", "started");
        }
        let Json(value) = Json::<T>::from_request(request, state)
            .await
            .map_err(|rejection| {
                if let Some(t) = &trace {
                    t.record("validation_json", "decode_rejected");
                }
                if rejection.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::payload_too_large()
                } else {
                    ApiError::new(
                        rejection.status(),
                        "invalid_json",
                        "Request JSON could not be accepted.",
                    )
                }
            })?;
        if let Err(error) = value.validate() {
            if let Some(t) = &trace {
                t.record("validation_json", "rejected");
            }
            return Err(error);
        }
        if let Some(t) = &trace {
            t.record("validation_json", "accepted");
        }
        Ok(Self(value))
    }
}

use axum::extract::{FromRequestParts, Path, Query};
use axum::http::request::Parts;

pub struct ValidatedQuery<T>(pub T);
impl<T, S> FromRequestParts<S> for ValidatedQuery<T>
where
    T: DeserializeOwned + Validate + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> ApiResult<Self> {
        let trace = parts.extensions.get::<TraceCapture>().cloned();
        if let Some(t) = &trace {
            t.record("validation_query", "started");
        }
        let Query(value) =
            Query::<T>::from_request_parts(parts, state)
                .await
                .map_err(|rejection| {
                    if let Some(t) = &trace {
                        t.record("validation_query", "decode_rejected");
                    }
                    ApiError::new(
                        rejection.status(),
                        "invalid_query",
                        "Request query could not be accepted.",
                    )
                })?;
        if let Err(error) = value.validate() {
            if let Some(t) = &trace {
                t.record("validation_query", "rejected");
            }
            return Err(error);
        }
        if let Some(t) = &trace {
            t.record("validation_query", "accepted");
        }
        Ok(Self(value))
    }
}

pub struct ValidatedPath<T>(pub T);
impl<T, S> FromRequestParts<S> for ValidatedPath<T>
where
    T: DeserializeOwned + Validate + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> ApiResult<Self> {
        let trace = parts.extensions.get::<TraceCapture>().cloned();
        if let Some(t) = &trace {
            t.record("validation_path", "started");
        }
        let Path(value) =
            Path::<T>::from_request_parts(parts, state)
                .await
                .map_err(|rejection| {
                    if let Some(t) = &trace {
                        t.record("validation_path", "decode_rejected");
                    }
                    ApiError::new(
                        rejection.status(),
                        "invalid_path",
                        "Request path could not be accepted.",
                    )
                })?;
        if let Err(error) = value.validate() {
            if let Some(t) = &trace {
                t.record("validation_path", "rejected");
            }
            return Err(error);
        }
        if let Some(t) = &trace {
            t.record("validation_path", "accepted");
        }
        Ok(Self(value))
    }
}
