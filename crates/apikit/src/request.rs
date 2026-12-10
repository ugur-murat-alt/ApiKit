use crate::{
    error::normalize_response,
    policy::{BudgetScope, RequestBudget, ResolvedLimits},
    Access, ApiError, ApiResult, TraceCapture,
};
use apikit_core::metrics::{OperationMetrics, OperationObservation, OperationOutcome};
use async_trait::async_trait;
use axum::{
    extract::{MatchedPath, Request, State},
    http::{header::HeaderName, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

#[derive(Clone, Debug)]
pub struct RequestContext {
    pub id: String,
    /// One absolute deadline, shared by authorization, extraction and handler work.
    pub deadline: Instant,
}

impl RequestContext {
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Run an awaited dependency operation within this request's remaining budget.
    /// Dropping a future cannot undo a committed side effect or stop blocking work.
    pub async fn run<T, F>(&self, cancellation: &RequestCancellation, operation: F) -> ApiResult<T>
    where
        F: Future<Output = ApiResult<T>>,
    {
        // Use the same monotonic clock and completion checks as secret,
        // resilience and adapter operations, retaining the request error codes.
        self.operation_context(cancellation)
            .run(operation)
            .await
            .map_err(|error| match error {
                crate::core::OperationError::Cancelled => cancelled_error(),
                crate::core::OperationError::Deadline => BudgetScope::Upstream.deadline_error(),
            })?
    }
}

/// Cooperative cancellation for the handler phase, available as an Axum extension.
///
/// Cancellation is signalled on response headers, deadline, or request-future drop.
/// It does not own detached tasks or cover streaming response bodies. An incoming
/// in-process extension is treated as a parent; completing a request never cancels
/// that parent or its other requests. HTTP headers cannot set this signal.
#[derive(Clone, Debug, Default)]
pub struct RequestCancellation {
    token: CancellationToken,
}

impl RequestCancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.token.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    pub fn child_token(&self) -> CancellationToken {
        self.token.child_token()
    }

    fn child(&self) -> Self {
        Self {
            token: self.child_token(),
        }
    }
}

/// Bound to the method route chosen by Axum, so nesting and automatic HEAD keep
/// the same policy. Fallbacks use this same lifecycle with the application budget.
#[derive(Clone)]
pub(crate) struct RequestRuntime {
    pub limits: ResolvedLimits,
    pub budget: RequestBudget,
    pub access: Access,
    pub authorizer: Option<Arc<dyn Authorizer>>,
    pub metrics: Option<RequestMetricHandles>,
}

/// Names are registered at router construction, never from an incoming URI.
#[derive(Clone)]
pub(crate) struct RequestMetricHandles {
    pub primary: OperationMetrics,
    pub head: Option<OperationMetrics>,
}

pub(crate) async fn manage(
    State(runtime): State<RequestRuntime>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let trace = request.extensions().get::<TraceCapture>().cloned();
    if let Some(trace) = &trace {
        trace.record("request", "received");
    }
    // Correlation is generated here; untrusted client IDs are never logged.
    let id = uuid::Uuid::new_v4().to_string();
    let trace_context = crate::extract_trace_context(request.headers())
        .map(|parent| parent.child())
        .unwrap_or_else(crate::TraceContext::new_root);
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str())
        .unwrap_or("unmatched");
    let span = tracing::info_span!(
        "api_request",
        request_id = %id,
        trace_id = %trace_context.trace_id(),
        span_id = %trace_context.span_id(),
        method = %request.method(),
        route = %route,
    );
    let mut deadline = started + runtime.limits.timeout;
    let mut deadline_scope = runtime.limits.deadline_scope;
    // Only trusted in-process middleware can supply a parent context. It may
    // shorten the deadline, never restart or extend the selected policy budget.
    if let Some(parent) = request.extensions().get::<RequestContext>() {
        if parent.deadline < deadline {
            deadline = parent.deadline;
            deadline_scope = BudgetScope::Upstream;
        }
    }
    let cancellation = request
        .extensions()
        .get::<RequestCancellation>()
        .map(RequestCancellation::child)
        .unwrap_or_default();
    let mut lifecycle = RequestGuard {
        started,
        cancellation: cancellation.clone(),
        trace: trace.clone(),
        span: span.clone(),
        metrics: runtime.metrics.as_ref().map(|handles| {
            let handle = if request.method() == axum::http::Method::HEAD {
                handles.head.as_ref().unwrap_or(&handles.primary)
            } else {
                &handles.primary
            };
            handle.start()
        }),
        finished: false,
    };
    request.extensions_mut().insert(RequestContext {
        id: id.clone(),
        deadline,
    });
    request.extensions_mut().insert(cancellation.clone());
    request.extensions_mut().insert(trace_context.clone());

    let (response, outcome) = async {
        if cancellation.is_cancelled() {
            if let Some(trace) = &trace {
                trace.record("cancellation", "requested");
            }
            return (cancelled_error().into_response(), "cancelled");
        }
        if Instant::now() >= deadline {
            if let Some(trace) = &trace {
                trace.record(deadline_scope.deadline_stage(), "exceeded");
            }
            return (
                deadline_scope.deadline_error().into_response(),
                "deadline_exceeded",
            );
        }
        let _lease = match runtime.budget.try_acquire(trace.as_ref()) {
            Ok(lease) => lease,
            Err(error) => return (error.into_response(), "rejected"),
        };
        let dispatch = async {
            if runtime.access != Access::Public {
                if let Some(trace) = &trace {
                    trace.record("authorization", "started");
                }
                // Configuration checks reject this state; still fail closed if
                // an internal caller ever constructs an incomplete runtime.
                let Some(authorizer) = &runtime.authorizer else {
                    if let Some(trace) = &trace {
                        trace.record("authorization", "unavailable");
                    }
                    return ApiError::internal().into_response();
                };
                if let Err(error) = authorizer
                    .authorize(request.headers(), &runtime.access)
                    .await
                {
                    if let Some(trace) = &trace {
                        trace.record("authorization", "rejected");
                    }
                    return error.into_response();
                }
                if let Some(trace) = &trace {
                    trace.record("authorization", "allowed");
                }
            }
            if let Some(trace) = &trace {
                trace.record("dispatch", "started");
            }
            // Native Tower/Axum body limits, extractors and the handler execute
            // inside the same admission lease and absolute deadline as auth.
            let response = next.run(request).await;
            if let Some(trace) = &trace {
                trace.record("dispatch", "completed");
            }
            response
        };
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                if let Some(trace) = &trace {
                    trace.record("cancellation", "requested");
                }
                (cancelled_error().into_response(), "cancelled")
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                if let Some(trace) = &trace {
                    trace.record(deadline_scope.deadline_stage(), "exceeded");
                }
                (deadline_scope.deadline_error().into_response(), "deadline_exceeded")
            }
            response = dispatch => (response, "completed"),
        }
    }
    .instrument(span)
    .await;

    let mut response = normalize_response(response, &id);
    response.headers_mut().insert(
        HeaderName::from_static("x-request-id"),
        HeaderValue::from_str(&id).expect("UUID is a valid header"),
    );
    // A trace identifier is correlation data, never identity or an access grant.
    // Do not echo the remote tracestate or arbitrary baggage into the response.
    response.headers_mut().insert(
        HeaderName::from_static("traceparent"),
        HeaderValue::from_str(&trace_context.traceparent())
            .expect("validated trace context is a valid header"),
    );
    lifecycle.finish(&response, outcome);
    response
}

fn cancelled_error() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "request_cancelled",
        "Request was cancelled.",
    )
}

/// Owns terminal signalling even if the outer service future is dropped before
/// a response exists. Cancellation says nothing about completed external writes.
struct RequestGuard {
    started: Instant,
    cancellation: RequestCancellation,
    trace: Option<TraceCapture>,
    span: tracing::Span,
    metrics: Option<OperationObservation>,
    finished: bool,
}

impl RequestGuard {
    fn finish(&mut self, response: &Response, outcome: &'static str) {
        self.finished = true;
        self.cancellation.cancel();
        if let Some(metrics) = self.metrics.take() {
            let measured = match outcome {
                "cancelled" => OperationOutcome::Cancelled,
                "deadline_exceeded" => OperationOutcome::Deadline,
                "rejected" => OperationOutcome::Rejected,
                _ if response.status().is_server_error() => OperationOutcome::ServerError,
                _ if response.status().is_client_error() => OperationOutcome::ClientError,
                _ => OperationOutcome::Success,
            };
            metrics.finish(measured);
        }
        if let Some(trace) = &self.trace {
            trace.record(
                "response_headers",
                if response.status().is_success() {
                    "success"
                } else {
                    "non_success"
                },
            );
            trace.record("request", outcome);
        }
        tracing::info!(
            parent: &self.span,
            status = response.status().as_u16(),
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            outcome,
            "api_request_finished",
        );
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.cancellation.cancel();
        if !self.finished {
            if let Some(trace) = &self.trace {
                trace.record("request", "dropped");
            }
            tracing::info!(
                parent: &self.span,
                elapsed_ms = self.started.elapsed().as_millis() as u64,
                outcome = "dropped",
                "api_request_finished",
            );
        }
    }
}

/// The application supplies identity verification and permission decisions.
/// Implementations must deny unknown or invalid credentials and fail closed on outage.
#[async_trait]
pub trait Authorizer: Send + Sync + 'static {
    async fn authorize(&self, headers: &HeaderMap, access: &Access) -> ApiResult<()>;
}
