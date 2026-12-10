use crate::{
    auth::{AuthenticationError, Authenticator},
    error::normalize_response,
    policy::{BudgetScope, RequestBudget, ResolvedLimits},
    Access, ApiError, ApiResult, TraceCapture,
};
use apikit_core::identity::{AuthorizationPolicy, PrincipalContext};
use apikit_core::metrics::{OperationMetrics, OperationObservation, OperationOutcome};
use apikit_core::OperationContext;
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
    pub metrics: Option<RequestMetricHandles>,
    pub deprecation: Option<crate::contract::DeprecationHeaders>,
    #[cfg(feature = "schema-validation")]
    pub schema_validation: Option<Arc<crate::schema_validation::PreparedValidation>>,
    #[cfg(feature = "traffic")]
    pub traffic: Option<crate::traffic::RouteTraffic>,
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
    // A context from another dispatch must never bypass this route's verifier.
    // HTTP headers cannot populate this extension either. Public and legacy
    // routes deliberately execute without a PrincipalContext.
    request.extensions_mut().remove::<PrincipalContext>();
    #[cfg(feature = "traffic")]
    if runtime.authenticator.is_some() {
        // Verified applications obtain traffic scope only from this dispatch's
        // principal. Legacy applications retain their explicit trusted adapter.
        request
            .extensions_mut()
            .remove::<crate::traffic::TrustedScope>();
    }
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
    let context = RequestContext {
        id: id.clone(),
        deadline,
    };
    let operation = context
        .operation_context(&cancellation)
        .with_trace_context(trace_context.clone());
    request.extensions_mut().insert(context);
    request.extensions_mut().insert(operation.clone());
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
        #[cfg(feature = "traffic")]
        let budget = crate::integrations::OperationBudget::from_context(&operation);
        let dispatch = async {
            let mut principal = None;
            #[cfg(feature = "schema-validation")]
            let method = request.method().clone();
            let response = async {
                #[cfg(feature = "traffic")]
                if let Some(traffic) = &runtime.traffic {
                    if let Some(response) = traffic.admit_global(&budget).await {
                        return response;
                    }
                }
                if runtime.access != Access::Public {
                    if let Some(trace) = &trace {
                        trace.record("authorization", "started");
                    }
                    let authorization =
                        authorize_request(&runtime, &mut request, &operation, deadline_scope).await;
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
                principal = request.extensions().get::<PrincipalContext>().cloned();
                #[cfg(feature = "traffic")]
                if let Some(traffic) = &runtime.traffic {
                    // Axum Body is Send, not Sync. Never retain &Request across
                    // an await; scoped charging needs only the trusted identity.
                    let scope = request
                        .extensions()
                        .get::<crate::traffic::TrustedScope>()
                        .cloned();
                    if let Some(response) = traffic.admit_scoped(scope.as_ref(), &budget).await {
                        return response;
                    }
                }
                if let Err(error) = crate::auth::check_principal(principal.as_ref()) {
                    return error.into_response();
                }
                #[cfg(feature = "schema-validation")]
                if let Some(validation) = &runtime.schema_validation {
                    request = match validation
                        .request(request, runtime.limits.max_body_bytes)
                        .await
                    {
                        Ok(request) => request,
                        Err(error) => return error.into_response(),
                    };
                }
                if let Err(error) = crate::auth::check_principal(principal.as_ref()) {
                    return error.into_response();
                }
                if let Some(trace) = &trace {
                    trace.record("dispatch", "started");
                }
                // Native Tower/Axum body limits, extractors and the handler execute
                // inside the same admission lease and absolute deadline as auth.
                #[cfg(feature = "traffic")]
                let response = if let Some(traffic) = &runtime.traffic {
                    traffic
                        .dispatch(request, next, &budget, runtime.limits.max_body_bytes)
                        .await
                } else {
                    next.run(request).await
                };
                #[cfg(not(feature = "traffic"))]
                let response = next.run(request).await;
                if let Some(trace) = &trace {
                    trace.record("dispatch", "completed");
                }
                response
            }
            .await;
            #[cfg(feature = "schema-validation")]
            let response = if let Some(validation) = &runtime.schema_validation {
                validation
                    .response(&method, normalize_response(response, &id))
                    .await
            } else {
                response
            };
            // Store waits and schema body reads may outlive the credential.
            if let Err(error) = crate::auth::check_principal(principal.as_ref()) {
                return error.into_response();
            }
            response
        };
        match operation.run(dispatch).await {
            Err(crate::core::OperationError::Cancelled) => {
                if let Some(trace) = &trace {
                    trace.record("cancellation", "requested");
                }
                (cancelled_error().into_response(), "cancelled")
            }
            Err(crate::core::OperationError::Deadline) => {
                if let Some(trace) = &trace {
                    trace.record(deadline_scope.deadline_stage(), "exceeded");
                }
                (
                    deadline_scope.deadline_error().into_response(),
                    "deadline_exceeded",
                )
            }
            Ok(response) => (response, "completed"),
        }
    }
    .instrument(span)
    .await;

    let mut response = normalize_response(response, &id);
    if let Some(deprecation) = &runtime.deprecation {
        deprecation.apply(response.headers_mut());
    }
    if response.status() == StatusCode::UNAUTHORIZED && runtime.access != Access::Public {
        if let Some(authenticator) = &runtime.authenticator {
            let challenge = authentication_response(
                AuthenticationError::InvalidCredentials,
                authenticator.security_scheme(),
            );
            if let Some(value) = challenge
                .headers()
                .get(axum::http::header::WWW_AUTHENTICATE)
            {
                response
                    .headers_mut()
                    .insert(axum::http::header::WWW_AUTHENTICATE, value.clone());
            }
        }
    }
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

async fn authorize_request(
    runtime: &RequestRuntime,
    request: &mut Request,
    context: &OperationContext,
    deadline_scope: BudgetScope,
) -> Result<(), Response> {
    if let Some(authenticator) = &runtime.authenticator {
        // Enforce the caller's context even for a custom verifier that forgets
        // to use it internally. Neither verification nor authorization renews it.
        let principal = context
            .run(authenticator.authenticate(request.headers(), context))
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
        #[cfg(feature = "traffic")]
        if let Ok(scope) = crate::traffic::TrustedScope::from_principal(&principal) {
            request.extensions_mut().insert(scope);
        }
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
