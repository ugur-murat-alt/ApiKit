use crate::{Access, ApiError, ApiResult, Config, TraceCapture};
use async_trait::async_trait;
use axum::{
    extract::{MatchedPath, Request, State},
    http::{header::HeaderName, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

#[derive(Clone, Debug)]
pub struct RequestContext {
    pub id: String,
    pub deadline: Instant,
}

impl RequestContext {
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

#[derive(Clone)]
pub(crate) struct RequestRuntime {
    pub config: Config,
    pub permits: Arc<Semaphore>,
}

pub(crate) async fn manage(
    State(runtime): State<RequestRuntime>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let trace = request.extensions().get::<TraceCapture>().cloned();
    if let Some(t) = &trace {
        t.record("request", "received");
    }
    let id = uuid::Uuid::new_v4().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".into());
    let method = request.method().clone();
    let timeout = runtime.config.request_timeout;
    request.extensions_mut().insert(RequestContext {
        id: id.clone(),
        deadline: started + timeout,
    });
    // No unbounded waiting queue. This bounds active handler futures, not streaming bodies.
    let mut response = match runtime.permits.try_acquire() {
        Ok(_permit) => {
            if let Some(t) = &trace {
                t.record("global_budget", "accepted");
            }
            match tokio::time::timeout(timeout, next.run(request)).await {
                Ok(response) => response,
                Err(_) => {
                    if let Some(t) = &trace {
                        t.record("global_deadline", "exceeded");
                    }
                    ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "request_deadline_exceeded",
                        "Request deadline exceeded.",
                    )
                    .into_response()
                }
            }
        }
        Err(_) => {
            if let Some(t) = &trace {
                t.record("global_budget", "rejected");
            }
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "capacity_exceeded",
                "Service capacity exceeded.",
            )
            .into_response()
        }
    };
    if let Some(t) = &trace {
        t.record(
            "response_headers",
            if response.status().is_success() {
                "success"
            } else {
                "non_success"
            },
        );
    }
    response.headers_mut().insert(
        HeaderName::from_static("x-request-id"),
        HeaderValue::from_str(&id).expect("UUID is a valid header"),
    );
    tracing::info!(request_id = %id, method = %method, route = %route, status = response.status().as_u16(), elapsed_ms = started.elapsed().as_millis() as u64, "api_request");
    response
}

/// The application supplies identity verification and permission decisions.
/// Implementations must deny unknown or invalid credentials and fail closed on outage.
#[async_trait]
pub trait Authorizer: Send + Sync + 'static {
    async fn authorize(&self, headers: &HeaderMap, access: &Access) -> ApiResult<()>;
}

#[derive(Clone)]
pub(crate) struct AccessState {
    pub access: Access,
    pub authorizer: Arc<dyn Authorizer>,
}

pub(crate) async fn authorize(
    State(state): State<AccessState>,
    request: Request,
    next: Next,
) -> Response {
    let trace = request.extensions().get::<TraceCapture>().cloned();
    if let Some(t) = &trace {
        t.record("authorization", "started");
    }
    match state
        .authorizer
        .authorize(request.headers(), &state.access)
        .await
    {
        Ok(()) => {
            if let Some(t) = &trace {
                t.record("authorization", "allowed");
            }
            next.run(request).await
        }
        Err(error) => {
            if let Some(t) = &trace {
                t.record("authorization", "rejected");
            }
            error.into_response()
        }
    }
}
