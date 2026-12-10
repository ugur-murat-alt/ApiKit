use crate::{
    auth::{AuthenticationError, Authenticator},
    error::normalize_response,
    policy::{BudgetScope, RequestBudget, ResolvedLimits},
    Access, ApiError, ApiResult, TraceCapture,
};
use apikit_core::identity::{AuthorizationPolicy, PrincipalContext};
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
    pub authenticator: Option<Arc<dyn Authenticator>>,
    pub authorization: Option<AuthorizationPolicy>,
}

pub(crate) async fn manage(
    State(runtime): State<RequestRuntime>,
    mut request: Request,
    next: Next,
) -> Response {
    // A context from another dispatch must never bypass this route's verifier.
    // HTTP headers cannot populate this extension either. Public and legacy
    // routes deliberately execute without a PrincipalContext.
    request.extensions_mut().remove::<PrincipalContext>();
    let started = Instant::now();
    let trace = request.extensions().get::<TraceCapture>().cloned();
    if let Some(trace) = &trace {
        trace.record("request", "received");
    }
    // Correlation is generated here; untrusted client IDs are never logged.
    let id = uuid::Uuid::new_v4().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str())
        .unwrap_or("unmatched");
    let span = tracing::info_span!(
        "api_request",
        request_id = %id,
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
        finished: false,
    };
    request.extensions_mut().insert(RequestContext {
        id: id.clone(),
        deadline,
    });
    request.extensions_mut().insert(cancellation.clone());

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
                let authorization = authorize_request(
                    &runtime,
                    &mut request,
                    &cancellation,
                    deadline_scope,
                )
                .await;
                if let Err(response) = authorization {
                    if let Some(trace) = &trace {
                        trace.record("authorization", "rejected");
                    }
                    return response;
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
    lifecycle.finish(&response, outcome);
    response
}

async fn authorize_request(
    runtime: &RequestRuntime,
    request: &mut Request,
    cancellation: &RequestCancellation,
    deadline_scope: BudgetScope,
) -> Result<(), Response> {
    let context = request
        .extensions()
        .get::<RequestContext>()
        .expect("managed request owns its context")
        .operation_context(cancellation);
    if let Some(authenticator) = &runtime.authenticator {
        // Enforce the caller's context even for a custom verifier that forgets
        // to use it internally. Neither verification nor authorization renews it.
        let principal = context
            .run(authenticator.authenticate(request.headers(), &context))
            .await
            .map_err(|error| operation_response(error, deadline_scope))?
            .map_err(|error| authentication_response(error, authenticator.security_scheme()))?;
        principal.check_validity().map_err(|_| {
            authentication_response(
                AuthenticationError::InvalidCredentials,
                authenticator.security_scheme(),
            )
        })?;
        if matches!(&runtime.access, Access::Permission(permission) if !principal.has_permission(permission))
        {
            return Err(forbidden_response());
        }
        if let Some(policy) = &runtime.authorization {
            // Object-specific policy is evaluated by app code after loading its
            // authoritative ResourceContext. Missing resource data denies here.
            policy
                .authorize(&principal, None)
                .map_err(|_| forbidden_response())?;
        }
        if let Some(authorizer) = &runtime.authorizer {
            authorizer
                .authorize_principal(&principal, request.headers(), &runtime.access)
                .await
                .map_err(IntoResponse::into_response)?;
        }
        // A slow application authorizer cannot admit a principal that expired
        // while it was running, or dispatch after request cancellation.
        context
            .check()
            .map_err(|error| operation_response(error, deadline_scope))?;
        principal.check_validity().map_err(|_| {
            authentication_response(
                AuthenticationError::InvalidCredentials,
                authenticator.security_scheme(),
            )
        })?;
        request.extensions_mut().insert(principal);
        Ok(())
    } else if let Some(authorizer) = &runtime.authorizer {
        // Compatibility path: an existing authorizer retains its decision
        // contract but cannot assert that a verified principal was produced.
        if runtime.authorization.is_some() {
            return Err(ApiError::internal().into_response());
        }
        authorizer
            .authorize(request.headers(), &runtime.access)
            .await
            .map_err(IntoResponse::into_response)?;
        context
            .check()
            .map_err(|error| operation_response(error, deadline_scope))
    } else {
        // Configuration rejects this state. Internal misuse must also deny.
        Err(ApiError::internal().into_response())
    }
}

fn operation_response(error: crate::core::OperationError, scope: BudgetScope) -> Response {
    match error {
        crate::core::OperationError::Cancelled => cancelled_error().into_response(),
        crate::core::OperationError::Deadline => scope.deadline_error().into_response(),
    }
}

fn authentication_response(error: AuthenticationError, scheme: crate::SecurityScheme) -> Response {
    error.into_response(&scheme)
}

fn forbidden_response() -> Response {
    ApiError::new(StatusCode::FORBIDDEN, "forbidden", "Access is denied.").into_response()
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
    finished: bool,
}

impl RequestGuard {
    fn finish(&mut self, response: &Response, outcome: &'static str) {
        self.finished = true;
        self.cancellation.cancel();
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

    /// Called after credential verification and declared access requirements.
    /// Existing implementations remain source-compatible. Override this method
    /// to make additional decisions using the verified context; arbitrary HTTP
    /// identity/tenant headers are never a substitute for its checked claims.
    async fn authorize_principal(
        &self,
        principal: &PrincipalContext,
        headers: &HeaderMap,
        access: &Access,
    ) -> ApiResult<()> {
        let _ = principal;
        self.authorize(headers, access).await
    }
}
