use crate::{
    auth::{AuthenticationError, Authenticator},
    error::normalize_response,
    policy::{BudgetLease, BudgetScope, RequestBudget, ResolvedLimits},
    Access, ApiError, ApiResult, TraceCapture,
};
use apikit_core::identity::{AuthorizationPolicy, PrincipalContext};
use apikit_core::metrics::{OperationMetrics, OperationObservation, OperationOutcome};
use apikit_core::OperationContext;
use async_trait::async_trait;
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{MatchedPath, Request},
    http::{
        header::{self, HeaderName},
        HeaderMap, HeaderValue, StatusCode,
    },
    response::{IntoResponse, Response},
};
use pin_project_lite::pin_project;
use std::{
    convert::Infallible,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::{CancellationToken, ReusableBoxFuture, WaitForCancellationFutureOwned};
use tower::{Layer, Service};
use tracing::Instrument;

#[derive(Clone, Debug)]
pub struct RequestContext {
    pub id: String,
    /// One absolute deadline, shared by authorization, extraction and handler work.
    /// Measured on the Tokio clock: identical to `std::time::Instant::now()` in
    /// production, virtual under a paused Tokio test clock. Compare it through
    /// [`RequestContext::remaining`] or `tokio::time::Instant::from_std`.
    pub deadline: Instant,
}

// One map entry for all request-owned views. The trace already lives in the
// operation, and the ID needs a String only for a RequestContext consumer.
#[derive(Clone)]
struct RequestScope {
    id: uuid::Uuid,
    cancellation: RequestCancellation,
    operation: OperationContext,
    #[cfg(feature = "byte-streams")]
    upload: Option<crate::byte_streams::UploadBinding>,
}

#[cfg(feature = "byte-streams")]
pub(crate) fn bind_upload(
    request: &mut Request,
    limits: crate::byte_streams::UploadBinding,
) -> ApiResult<()> {
    let scope = request
        .extensions_mut()
        .get_mut::<RequestScope>()
        .ok_or_else(ApiError::internal)?;
    scope.upload = Some(limits);
    Ok(())
}

#[cfg(feature = "byte-streams")]
pub(crate) fn take_upload(request: &mut Request) -> Option<crate::byte_streams::UploadBinding> {
    request
        .extensions_mut()
        .get_mut::<RequestScope>()?
        .upload
        .take()
}

/// Extract a managed RequestContext, RequestCancellation, OperationContext or
/// TraceContext. Unrelated Axum extensions cannot replace these projections.
/// Missing scope is an internal error, never a fresh budget.
pub struct FromScope<T>(pub T);

macro_rules! scope_view {
    ($ty:ty, |$scope:ident| $value:expr) => {
        impl FromScope<$ty> {
            /// Read the same view from a raw HTTP or gRPC request.
            pub fn from_extensions(extensions: &axum::http::Extensions) -> Option<$ty> {
                let $scope = extensions.get::<RequestScope>()?;
                Some($value)
            }
        }

        impl<S: Send + Sync> axum::extract::FromRequestParts<S> for FromScope<$ty> {
            type Rejection = ApiError;

            async fn from_request_parts(
                parts: &mut axum::http::request::Parts,
                _: &S,
            ) -> ApiResult<Self> {
                Self::from_extensions(&parts.extensions)
                    .map(Self)
                    .ok_or_else(ApiError::internal)
            }
        }
    };
}

scope_view!(RequestContext, |scope| RequestContext {
    id: scope.id.hyphenated().to_string(),
    deadline: scope.operation.deadline().into_std(),
});
scope_view!(RequestCancellation, |scope| scope.cancellation.clone());
scope_view!(OperationContext, |scope| scope.operation.clone());
scope_view!(crate::TraceContext, |scope| scope
    .operation
    .trace_context()?
    .clone());

impl RequestContext {
    pub fn remaining(&self) -> Duration {
        // The request lifecycle runs on the Tokio clock (virtual under paused tests).
        tokio::time::Instant::from_std(self.deadline)
            .saturating_duration_since(tokio::time::Instant::now())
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

/// Cooperative cancellation through response-body completion, extracted with FromScope.
///
/// Cancellation is signalled on body completion, deadline, or request/body drop.
/// It does not own detached tasks. An incoming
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
pub(crate) struct RequestRuntime {
    pub limits: ResolvedLimits,
    pub clients: Option<Arc<crate::client::Clients>>,
    pub budget: RequestBudget,
    pub control: RequestControl,
    pub access: Access,
    pub authorizer: Option<Arc<dyn Authorizer>>,
    pub authenticator: Option<Arc<dyn Authenticator>>,
    pub authorization: Option<AuthorizationPolicy>,
    pub csrf_header: Option<Arc<str>>,
    pub redirect_status: Option<u16>,
    pub protocol_transition: bool,
    pub private_no_store: bool,
    pub errors: Option<crate::ErrorFormat>,
    pub response_headers: Option<Arc<crate::contract::ResponseHeaderMap>>,
    pub metrics: Option<RequestMetricHandles>,
    pub deprecation: Option<crate::contract::DeprecationHeaders>,
    pub headers: Option<Arc<[crate::headers::HeaderValidator]>>,
    #[cfg(feature = "byte-streams")]
    pub bytes: Option<crate::byte_streams::ByteRouteRuntime>,
    /// The route answers with files.
    #[cfg(feature = "files")]
    pub files: Option<crate::files::Limits>,
    /// The route takes as long as the client sends, up to this without anything.
    #[cfg(feature = "uploads")]
    pub receives: Option<Duration>,
    #[cfg(feature = "grpc")]
    pub grpc: Option<crate::grpc::RpcMetadata>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub connection: Option<Arc<crate::realtime::ConnectionRuntime>>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub connection_success: Option<u16>,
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

/// Compose the existing coordinator with native Tower services before Axum
/// erases the route type. Readiness stays with the exact service that is called;
/// no per-request boxed `Next` service or extra state extractor is needed.
#[derive(Clone)]
pub(crate) struct RequestLayer(Arc<RequestPlan>);

// Keep the resolved limits in the same shared allocation as the runtime.
// Axum clones the service when dispatching. Its size must not grow with
// the number of precomputed policy decisions.
struct RequestPlan {
    runtime: RequestRuntime,
    limit: Option<usize>,
    extractor_limit: Option<usize>,
}

impl RequestLayer {
    pub(crate) fn new(runtime: RequestRuntime) -> Self {
        // Resolve the transport and extraction policy once at registration.
        let limit = Some(runtime.limits.max_body_bytes);
        // Tonic owns per-message limits for streaming RPCs.
        #[cfg(feature = "grpc")]
        let limit = limit.filter(|_| runtime.grpc.is_none());
        // An upload knows how much may arrive.
        #[cfg(feature = "uploads")]
        let limit = limit.filter(|_| runtime.receives.is_none());
        let extractor_limit = limit;
        // The sealed adapter passes only parts and a bounded reader to
        // the handler. No body extractor can consume the Axum extension.
        #[cfg(feature = "byte-streams")]
        let extractor_limit =
            extractor_limit.filter(|_| runtime.bytes.as_ref().is_none_or(|route| !route.borrowed));
        // Registered uploads enforce both bounds in their byte reader
        // or Limited adapter. Download-only routes still need it here.
        #[cfg(feature = "byte-streams")]
        let limit = limit.filter(|_| {
            runtime
                .bytes
                .as_ref()
                .is_none_or(|route| route.request.is_none())
        });
        Self(Arc::new(RequestPlan {
            runtime,
            limit,
            extractor_limit,
        }))
    }
}

impl<S> Layer<S> for RequestLayer {
    type Service = RequestService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestService {
            inner,
            plan: self.0.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct RequestService<S> {
    inner: S,
    plan: Arc<RequestPlan>,
}

type RequestResult = Result<Response, Infallible>;
type WorkerBox<T> = ReusableBoxFuture<'static, T>;
type WorkerSlot<T> = std::thread::LocalKey<std::cell::Cell<Option<WorkerBox<T>>>>;

// At most one completed coordinator and one completed typed upload per
// worker. Only framework async wrappers may enter these slots. They drop
// all user futures and captures before Ready. Pending or unwinding work
// always drops normally, including on client disconnect.
std::thread_local! {
    static DISPATCH_BOX: std::cell::Cell<Option<WorkerBox<RequestResult>>> = const { std::cell::Cell::new(None) };
    #[cfg(feature = "byte-streams")]
    static UPLOAD_BOX: std::cell::Cell<Option<WorkerBox<Response>>> = const { std::cell::Cell::new(None) };
}

pub(crate) struct WorkerFuture<T: 'static> {
    task: Option<WorkerBox<T>>,
    slot: &'static WorkerSlot<T>,
}

pub(crate) type DispatchFuture = WorkerFuture<RequestResult>;

impl DispatchFuture {
    fn new(plan: Arc<RequestPlan>, request: Request, next: impl Dispatch + 'static) -> Self {
        Self::wrap(&DISPATCH_BOX, manage(plan, request, next))
    }
}

#[cfg(feature = "byte-streams")]
impl WorkerFuture<Response> {
    pub(crate) fn upload<R: IntoResponse>(
        future: impl Future<Output = R> + Send + 'static,
    ) -> Self {
        Self::wrap(&UPLOAD_BOX, async move { future.await.into_response() })
    }
}

impl<T> WorkerFuture<T> {
    fn wrap(
        slot: &'static WorkerSlot<T>,
        future: impl Future<Output = T> + Send + 'static,
    ) -> Self {
        let task = if let Ok(Some(mut spare)) = slot.try_with(std::cell::Cell::take) {
            // Different route layouts fall back to a fresh allocation.
            spare.set(future);
            spare
        } else {
            ReusableBoxFuture::new(future)
        };
        Self {
            task: Some(task),
            slot,
        }
    }
}

impl<T> Future for WorkerFuture<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let task = self.task.as_mut().expect("task polled after completion");
        let result = std::task::ready!(task.poll(cx));
        if std::mem::size_of_val(task.get_pin().as_ref().get_ref()) <= 16 * 1024 {
            let completed = self.task.take();
            let _ = self.slot.try_with(|slot| slot.set(completed));
        }
        Poll::Ready(result)
    }
}

impl<S> Service<Request> for RequestService<S>
where
    S: Service<Request, Error = Infallible> + Clone + Send + 'static,
    S::Response: IntoResponse,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = Infallible;
    type Future = DispatchFuture;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let replacement = self.inner.clone();
        let ready = std::mem::replace(&mut self.inner, replacement);
        DispatchFuture::new(
            self.plan.clone(),
            request,
            NativeDispatch {
                ready,
                limit: self.plan.limit,
                extractor_limit: self.plan.extractor_limit,
            },
        )
    }
}

/// A concrete continuation shared by normal and traffic dispatch. The return
/// future remains statically typed, including cache/idempotency miss paths.
pub(crate) trait Dispatch: Send {
    fn run(self, request: Request) -> impl Future<Output = Response> + Send;
}

struct NativeDispatch<S> {
    ready: S,
    limit: Option<usize>,
    extractor_limit: Option<usize>,
}

// Apply the native frame limiter only in the inbound direction. Running this
// at dispatch keeps auth, admission and traffic replay ahead of extraction.
// An empty body still needs its declared length checked.
fn limit_request(request: Request, max: usize) -> Option<Request> {
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<usize>().ok());
    if declared.is_some_and(|length| length > max) {
        return None;
    }
    if request.body().is_end_stream() {
        return Some(request);
    }
    Some(request.map(|body| Body::new(http_body_util::Limited::new(body, declared.unwrap_or(max)))))
}

impl<S> Dispatch for NativeDispatch<S>
where
    S: Service<Request, Error = Infallible> + Send,
    S::Response: IntoResponse,
    S::Future: Send,
{
    async fn run(mut self, request: Request) -> Response {
        let request = match self.limit {
            Some(max) => match limit_request(request, max) {
                Some(request) => request,
                None => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            },
            None => request,
        };
        // No extractor can consume bytes from a completed native body.
        // Declared lengths have already been checked above or by upload
        // admission. Install Axum's policy for live bodies available to
        // extractors, including regular uploads, on the ready service.
        let future = match self.extractor_limit {
            Some(max) if !request.body().is_end_stream() => {
                axum::extract::DefaultBodyLimit::max(max)
                    .layer(self.ready)
                    .call(request)
            }
            _ => self.ready.call(request),
        };
        match future.await {
            Ok(response) => response.into_response(),
            Err(error) => match error {},
        }
    }
}

fn correlation_headers(
    id: [u8; uuid::fmt::Hyphenated::LENGTH],
    traceparent: [u8; 55],
) -> (HeaderValue, HeaderValue) {
    let mut storage = [0; uuid::fmt::Hyphenated::LENGTH + 55];
    storage[..id.len()].copy_from_slice(&id);
    storage[id.len()..].copy_from_slice(&traceparent);
    let mut bytes = Bytes::from_owner(storage);
    let id = bytes.split_to(id.len());
    (
        HeaderValue::from_maybe_shared(id).expect("UUID is a valid header"),
        HeaderValue::from_maybe_shared(bytes).expect("validated trace context is a valid header"),
    )
}

fn inherit_request(
    extensions: &mut axum::http::Extensions,
    deadline: &mut tokio::time::Instant,
    deadline_scope: &mut BudgetScope,
) -> RequestCancellation {
    // Only trusted in-process middleware can supply a parent context. It may
    // shorten the deadline, never restart or extend the selected policy budget.
    let parent_scope = extensions.remove::<RequestScope>();
    let parent_context = extensions.remove::<RequestContext>();
    for parent in [
        parent_context.map(|p| tokio::time::Instant::from_std(p.deadline)),
        parent_scope.as_ref().map(|p| p.operation.deadline()),
    ]
    .into_iter()
    .flatten()
    {
        if parent < *deadline {
            *deadline = parent;
            *deadline_scope = BudgetScope::Upstream;
        }
    }
    let supplied = extensions.remove::<RequestCancellation>();
    let cancellation = parent_scope
        .as_ref()
        .map(|p| &p.cancellation)
        .or(supplied.as_ref())
        .map(RequestCancellation::child)
        .unwrap_or_default();
    // Do not expose stale standalone views during redispatch.
    extensions.remove::<OperationContext>();
    extensions.remove::<crate::TraceContext>();
    cancellation
}

// Fast responses do not need a registered shutdown waker. If the producer
// yields, register before returning Pending to observe a concurrent shutdown.
// Once waiting, poll cancellation first on every wake (biased select order).
async fn until_forced<T>(
    shutdown: &RequestShutdown,
    operation: impl Future<Output = Result<T, crate::core::OperationError>>,
) -> Result<T, crate::core::OperationError> {
    let mut operation = std::pin::pin!(operation);
    let mut signal = std::pin::pin!(shutdown.forced.cancelled());
    let mut waiting = false;
    std::future::poll_fn(|cx| {
        let cancelled = Poll::Ready(Err(crate::core::OperationError::Cancelled));
        if waiting {
            if signal.as_mut().poll(cx).is_ready() {
                return cancelled;
            }
            return operation.as_mut().poll(cx);
        }
        if shutdown.is_forced() {
            return cancelled;
        }
        if let Poll::Ready(result) = operation.as_mut().poll(cx) {
            return Poll::Ready(result);
        }
        waiting = true;
        if signal.as_mut().poll(cx).is_ready() {
            cancelled
        } else {
            Poll::Pending
        }
    })
    .await
}

async fn manage(
    plan: Arc<RequestPlan>,
    mut request: Request,
    next: impl Dispatch,
) -> Result<Response, Infallible> {
    let runtime = &plan.runtime;
    // A context from another dispatch must never bypass this route's verifier.
    // HTTP headers cannot populate this extension either. Public and legacy
    // routes deliberately execute without a PrincipalContext.
    request.extensions_mut().remove::<PrincipalContext>();
    request
        .extensions_mut()
        .remove::<crate::auth::VerifiedContext>();
    #[cfg(any(feature = "websocket", feature = "sse"))]
    request
        .extensions_mut()
        .remove::<crate::realtime::ConnectionAdmission>();
    #[cfg(feature = "traffic")]
    if runtime.authenticator.is_some() {
        // Verified applications obtain traffic scope only from this dispatch's
        // principal. Legacy applications retain their explicit trusted adapter.
        request
            .extensions_mut()
            .remove::<crate::traffic::TrustedScope>();
    }
    let is_head = request.method() == axum::http::Method::HEAD;
    #[cfg(feature = "files")]
    let asked = runtime
        .files
        .map(|limits| (Box::new(crate::files::Asked::of(&request)), limits));
    // One clock for admission, operation and body deadlines: OperationContext
    // and ManagedBody check the Tokio clock, so the budget starts on it too.
    let started = tokio::time::Instant::now();
    let trace = request.extensions().get::<TraceCapture>().cloned();
    if let Some(trace) = &trace {
        trace.record("request", "received");
    }
    // Correlation is generated here; untrusted client IDs are never logged.
    let mut id_buffer = [0; uuid::fmt::Hyphenated::LENGTH];
    let request_id = uuid::Uuid::new_v4();
    let id: &str = request_id.hyphenated().encode_lower(&mut id_buffer);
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
    #[cfg(feature = "grpc")]
    let grpc_timeout = runtime
        .grpc
        .as_ref()
        .map(|_| crate::grpc::validate_request(&request));
    #[cfg(feature = "grpc")]
    if let Some(Ok(Some(timeout))) = &grpc_timeout {
        if let Some(remote) = started.checked_add(*timeout) {
            if remote < deadline {
                deadline = remote;
                deadline_scope = BudgetScope::Upstream;
            }
        }
    }
    let cancellation =
        inherit_request(request.extensions_mut(), &mut deadline, &mut deadline_scope);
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
        lease: None,
        #[cfg(feature = "operations")]
        shared_lease: None,
        #[cfg(feature = "byte-streams")]
        byte_admission: None,
        shutdown: runtime.control.shutdown.clone(),
        #[cfg(feature = "grpc")]
        grpc_code: None,
    };
    // This is the request's own operation, so share its already-isolated
    // cancellation token. Public dependency contexts still create children.
    let client = runtime.clients.as_ref();
    let operation = OperationContext::new(deadline, cancellation.token.clone())
        .with_trace_context(trace_context.clone())
        .with_client(client.and_then(|clients| clients.of(&request)));
    request.extensions_mut().insert(RequestScope {
        id: request_id,
        cancellation: cancellation.clone(),
        operation: operation.clone(),
        #[cfg(feature = "byte-streams")]
        upload: None,
    });
    #[cfg(feature = "grpc")]
    if let Some(metadata) = &runtime.grpc {
        request.extensions_mut().insert(metadata.clone());
    }

    let mut principal_expiry = None;

    #[cfg_attr(not(feature = "files"), allow(unused_mut))]
    let (response, mut outcome) = async {
        #[cfg(feature = "grpc")]
        if let Some(Err(status)) = grpc_timeout {
            return (crate::grpc::status_response(status), "completed");
        }
        if cancellation.is_cancelled() {
            if let Some(trace) = &trace {
                trace.record("cancellation", "requested");
            }
            return (cancelled_error().into_response(), "cancelled");
        }
        if tokio::time::Instant::now() >= deadline {
            if let Some(trace) = &trace {
                trace.record(deadline_scope.deadline_stage(), "exceeded");
            }
            return (
                deadline_scope.deadline_error().into_response(),
                "deadline_exceeded",
            );
        }
        lifecycle.lease = Some(match runtime.budget.try_acquire(trace.as_ref()) {
            Ok(lease) => lease,
            Err(error) => return (error.into_response(), "rejected"),
        });
        #[cfg(feature = "operations")]
        if runtime.budget.shares_lease {
            let shared = Arc::new(CallLease::new(
                lifecycle.lease.take(),
                runtime.control.shutdown.clone(),
            ));
            request.extensions_mut().insert(shared.clone());
            lifecycle.shared_lease = Some(shared);
        }
        #[cfg(feature = "traffic")]
        let budget = crate::integrations::OperationBudget::from_context(&operation);
        let dispatch = async {
            #[cfg(feature = "schema-validation")]
            let method = request.method().clone();
            let response = async {
                // Axum automatically routes HEAD to GET. Browser protocol
                // transitions must not create or consume state through HEAD.
                if runtime.protocol_transition && is_head {
                    let mut response = ApiError::new(
                        StatusCode::METHOD_NOT_ALLOWED, "protocol_method_not_allowed",
                        "This protocol operation requires its declared method.",
                    ).into_response();
                    response.headers_mut().insert(axum::http::header::ALLOW, HeaderValue::from_static("GET"));
                    return response;
                }
                #[cfg(feature = "traffic")]
                if let Some(traffic) = &runtime.traffic {
                    if let Some(response) = Box::pin(traffic.admit_global(&budget)).await {
                        return response;
                    }
                }
                // What is revoked while the caller is verified reaches the
                // connection through this.
                #[cfg(any(feature = "websocket", feature = "sse"))]
                let mut ticket = None;
                let verify = runtime.access != Access::Public;
                #[cfg(any(feature = "websocket", feature = "sse"))]
                let verify = verify
                    || runtime
                        .connection
                        .as_ref()
                        .is_some_and(|connection| connection.has_credential(request.headers()));
                if verify {
                    #[cfg(any(feature = "websocket", feature = "sse"))]
                    if let Some(connection) = &runtime.connection {
                        ticket = Some(connection.ticket());
                    }
                    if let Some(trace) = &trace {
                        trace.record("authorization", "started");
                    }
                    // Keep the verifier's state out of every public request
                    // future. The allocation is paid only by protected routes;
                    // the same verifier and completion checks still run.
                    let authorization = Box::pin(authorize_request(
                        runtime,
                        &mut request,
                        &operation,
                        deadline_scope,
                    ))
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
                // Deferred checks need only the immutable credential lifetime.
                // Keep the full verified identity in the request extension.
                principal_expiry = request
                    .extensions()
                    .get::<PrincipalContext>()
                    .and_then(PrincipalContext::expires_at);
                #[cfg(feature = "traffic")]
                if let Some(traffic) = &runtime.traffic {
                    // Axum Body is Send, not Sync. Never retain &Request across
                    // an await; scoped charging needs only the trusted identity.
                    let scope = request
                        .extensions()
                        .get::<crate::traffic::TrustedScope>()
                        .cloned();
                    if let Some(response) =
                        Box::pin(traffic.admit_scoped(scope.as_ref(), &budget)).await
                    {
                        return response;
                    }
                }
                if let Err(error) = check_principal_expiry(principal_expiry) {
                    return error.into_response();
                }
                // Authentication and scoped admission have already succeeded.
                // Validate before cache/replay dispatch so those responses cannot
                // bypass a required operation header. No work when unconfigured.
                if let Some(headers) = &runtime.headers {
                    for header in headers.iter() {
                        if let Err(error) = header.validate(&mut request) {
                            return error.into_response();
                        }
                    }
                }
                #[cfg(feature = "byte-streams")]
                if let Some(bytes) = &runtime.bytes {
                    lifecycle.byte_admission = match bytes.admit(&mut request, runtime.limits.max_body_bytes) {
                        Ok(admission) => Some(admission),
                        Err(error) => return error.into_response(),
                    };
                }
                #[cfg(feature = "schema-validation")]
                if let Some(validation) = runtime
                    .schema_validation
                    .as_ref()
                    .filter(|validation| !validation.request_is_passthrough(request.headers()))
                {
                    request = match Box::pin(
                        validation.request(request, runtime.limits.max_body_bytes),
                    )
                    .await
                    {
                        Ok(request) => request,
                        Err(error) => return error.into_response(),
                    };
                }
                if let Err(error) = check_principal_expiry(principal_expiry) {
                    return error.into_response();
                }
                #[cfg(any(feature = "websocket", feature = "sse"))]
                if let Some(connection) = &runtime.connection {
                    // Axum supplies automatic HEAD for GET routes; a HEAD
                    // request must never reserve a connection or start a worker.
                    if request.method() != axum::http::Method::GET {
                        let mut response = ApiError::new(
                            StatusCode::METHOD_NOT_ALLOWED,
                            "realtime_method_not_allowed",
                            "Real-time connections require GET.",
                        )
                        .into_response();
                        response
                            .headers_mut()
                            .insert(axum::http::header::ALLOW, HeaderValue::from_static("GET"));
                        return response;
                    }
                    let principal = request.extensions().get::<PrincipalContext>().cloned();
                    let admission = match connection.admit(
                        request.headers(),
                        principal,
                        ticket.as_ref(),
                        &operation,
                        id.to_owned(),
                    ) {
                        Ok(admission) => admission,
                        Err(error) => return error.into_response(),
                    };
                    #[cfg(all(feature = "websocket", feature = "operations"))]
                    let admission = admission.verified_by(runtime.authenticator.clone());
                    request.extensions_mut().insert(admission);
                    drop(ticket.take());
                }
                if let Some(trace) = &trace {
                    trace.record("dispatch", "started");
                }
                // Native Tower/Axum body limits, extractors and the handler execute
                // inside the same admission lease and absolute deadline as auth.
                let execute = async {
                #[cfg(feature = "traffic")]
                let response = if let Some(traffic) = &runtime.traffic {
                    Box::pin(traffic.dispatch(
                            request,
                            next,
                            &budget,
                            runtime.limits.max_body_bytes,
                            #[cfg(all(feature = "schema-validation", feature = "http-cache"))]
                            runtime.schema_validation.as_deref(),
                        ))
                    .await
                } else {
                    next.run(request).await
                };
                #[cfg(not(feature = "traffic"))]
                let response = next.run(request).await;
                response
                };
                #[cfg(any(feature = "grpc", feature = "byte-streams"))]
                let credential_bound = {
                    let mut bound = false;
                    #[cfg(feature = "grpc")]
                    { bound |= runtime.grpc.is_some(); }
                    #[cfg(feature = "byte-streams")]
                    { bound |= runtime.bytes.is_some(); }
                    bound
                };
                #[cfg(any(feature = "grpc", feature = "byte-streams"))]
                let response = if credential_bound {
                    if let Some(expiry) = principal_expiry {
                        tokio::select! {
                            biased;
                            _ = tokio::time::sleep(expiry.duration_since(std::time::SystemTime::now()).unwrap_or_default()) => credential_expired_response(runtime),
                            response = execute => response,
                        }
                    } else { execute.await }
                } else { execute.await };
                #[cfg(not(any(feature = "grpc", feature = "byte-streams")))]
                let response = execute.await;
                #[cfg(feature = "byte-streams")]
                let response = if let Some(bytes) = &runtime.bytes {
                    bytes.validate_response(response)
                } else if response.extensions().get::<crate::byte_streams::ManagedByteResponse>().is_some() {
                    crate::byte_streams::contract_error().into_response()
                } else { response };
                if let Some(trace) = &trace {
                    trace.record("dispatch", "completed");
                }
                response
            }
            .await;
            let response = if runtime.redirect_status.is_some_and(|success| {
                (response.status().is_success() || response.status().is_redirection())
                    && (success != response.status().as_u16()
                        || !crate::contract::valid_redirect_location(response.headers())
                        || response.body().size_hint().exact() != Some(0))
            })
                || runtime.response_headers.as_ref().filter(|_| {
                    // A file has its headers only once it is answered.
                    #[cfg(feature = "files")]
                    { response.extensions().get::<crate::files::FileReply>().is_none() }
                    #[cfg(not(feature = "files"))]
                    { true }
                }).is_some_and(|declared| !crate::contract::valid_response_headers(declared, response.status().as_u16(), response.headers()))
            {
                ApiError::internal().into_response()
            } else { response };
            #[cfg(feature = "schema-validation")]
            let response = if let Some(validation) = &runtime.schema_validation {
                #[cfg(any(feature = "websocket", feature = "sse"))]
                let connected = runtime.connection_success == Some(response.status().as_u16())
                    && response
                        .extensions()
                        .get::<crate::realtime::Connected>()
                        .is_some();
                #[cfg(not(any(feature = "websocket", feature = "sse")))]
                let connected = false;
                if connected {
                    // Typed transport messages are validated by their codec.
                    // Only this registered successful handoff avoids collecting
                    // a long-lived response into the HTTP schema validator.
                    response
                } else {
                    let response = normalize_response(response, id);
                    if validation.response_is_passthrough(&method, response.status()) {
                        response
                    } else {
                        Box::pin(validation.response(&method, response)).await
                    }
                }
            } else {
                response
            };
            // Store waits and schema body reads may outlive the credential.
            if let Err(error) = check_principal_expiry(principal_expiry) {
                return error.into_response();
            }
            response
        };
        let result = until_forced(&runtime.control.shutdown, operation.run(dispatch)).await;
        match result {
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

    #[cfg(feature = "uploads")]
    let mut response = response;
    #[cfg(feature = "uploads")]
    if let Some(receiving) = response
        .extensions_mut()
        .remove::<crate::uploads::Receiving>()
    {
        let received = receive(runtime, receiving, &mut lifecycle, principal_expiry);
        response = Box::pin(received).await;
        deadline = far_future();
    }
    #[cfg(feature = "grpc")]
    let response = if runtime.grpc.is_some() {
        crate::error::grpc_response(response)
    } else {
        normalize_response(response, id)
    };
    #[cfg(not(feature = "grpc"))]
    let response = normalize_response(response, id);
    let mut response = response;
    #[cfg(feature = "files")]
    let mut sends_file = false;
    #[cfg(feature = "files")]
    if let Some(file) = response
        .extensions_mut()
        .remove::<crate::files::FileReply>()
    {
        principal_expiry = match (principal_expiry, file.expiry()) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
        let file = file.expires(principal_expiry);
        let answered = file_response(runtime, file, asked, response, deadline, id)
            .instrument(lifecycle.span.clone());
        let ended;
        (response, ended) = Box::pin(answered).await;
        match ended {
            FileOutcome::Sends => {
                // It has a place of its own and may take hours. Others need this one.
                sends_file = true;
                lifecycle.release();
            }
            FileOutcome::Late => outcome = "deadline_exceeded",
            FileOutcome::Cut => outcome = "cancelled",
            FileOutcome::Answered => {}
        }
        // What was read is in memory. A client may take its time for it.
        deadline = far_future();
    }
    if runtime.private_no_store {
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    #[cfg(feature = "grpc")]
    if runtime.grpc.is_some() {
        lifecycle.grpc_code = crate::grpc::code(response.headers());
    }
    if let Some(deprecation) = &runtime.deprecation {
        deprecation.apply(response.headers_mut());
    }
    if response.status() == StatusCode::UNAUTHORIZED && runtime.access != Access::Public {
        if let Some(authenticator) = &runtime.authenticator {
            let challenge = authentication_response(
                AuthenticationError::InvalidCredentials,
                authenticator.security_scheme(),
            );
            // One the application chose for its own answer stays.
            let own = response
                .extensions()
                .get::<crate::error::PreserveErrorResponse>()
                .and(response.headers().get(axum::http::header::WWW_AUTHENTICATE));
            if let Some(value) = challenge
                .headers()
                .get(axum::http::header::WWW_AUTHENTICATE)
                .filter(|_| own.is_none())
            {
                response
                    .headers_mut()
                    .insert(axum::http::header::WWW_AUTHENTICATE, value.clone());
            }
        }
    }
    if let Some(format) = &runtime.errors {
        response = format.apply(response, id);
    }
    // Both headers are generated here and share the response lifetime.
    // A single fixed owner keeps either value valid if cloned independently.
    // Never copy incoming baggage or tracestate into the response.
    let (request_id, traceparent) =
        correlation_headers(id_buffer, trace_context.traceparent_bytes());
    response
        .headers_mut()
        .insert(HeaderName::from_static("x-request-id"), request_id);
    response
        .headers_mut()
        .insert(HeaderName::from_static("traceparent"), traceparent);
    let status = response.status();
    if let Some(trace) = &trace {
        trace.record(
            "response_headers",
            if status.is_success() {
                "success"
            } else {
                "non_success"
            },
        );
    }
    #[cfg(any(feature = "websocket", feature = "sse"))]
    if let Some(connected) = response
        .extensions_mut()
        .remove::<crate::realtime::Connected>()
    {
        if outcome == "completed" && runtime.connection_success == Some(status.as_u16()) && !is_head
        {
            // The private handoff marker cannot be supplied through HTTP. Its
            // commit opens the already-owned worker after every handshake check
            // has completed. HTTP cancellation ends here; connection ownership
            // uses its independent token, capacity and lifetime policy.
            connected.commit();
            lifecycle.finish(status, outcome);
            return Ok(response);
        }
        // Dropping an uncommitted marker cancels any reserved transport worker.
    }
    // Successful declared byte-route responses retain the credential timer,
    // including a native request Body returned by an upload-only handler.
    // Existing native gRPC and ordinary HTTP response semantics remain distinct.
    #[cfg(feature = "byte-streams")]
    let download = if crate::byte_streams::ManagedByteResponse::detach(&mut response) {
        runtime.bytes.as_ref().and_then(|route| route.response)
    } else {
        None
    };
    #[cfg(any(feature = "grpc", feature = "byte-streams", feature = "files"))]
    let body_expiry = {
        let mut credential_bound = false;
        #[cfg(feature = "grpc")]
        {
            credential_bound |= runtime.grpc.is_some();
        }
        #[cfg(feature = "byte-streams")]
        {
            credential_bound |= runtime.bytes.is_some() && status.is_success();
        }
        #[cfg(feature = "files")]
        {
            credential_bound |= sends_file;
        }
        if credential_bound {
            principal_expiry
        } else {
            None
        }
    };
    // An already failed dispatch must still deliver its bounded problem body.
    // HEAD and known-empty responses have no application body lifetime to own.
    Ok(if outcome != "completed" {
        lifecycle.finish(status, outcome);
        response
    } else if response.body().is_end_stream() {
        drop(std::mem::replace(response.body_mut(), Body::empty()));
        lifecycle.finish(status, outcome);
        response
    } else {
        response.map(|body| {
            let protocol = {
                #[cfg(any(feature = "grpc", feature = "byte-streams", feature = "files"))]
                {
                    BodyProtocol {
                        #[cfg(feature = "grpc")]
                        grpc: runtime.grpc.is_some(),
                        credential_expiry: body_expiry.map(|expiry| {
                            Box::pin(tokio::time::sleep(
                                expiry
                                    .duration_since(std::time::SystemTime::now())
                                    .unwrap_or_default(),
                            ))
                        }),
                    }
                }
                #[cfg(not(any(feature = "grpc", feature = "byte-streams", feature = "files")))]
                {
                    BodyProtocol
                }
            };
            #[cfg(feature = "byte-streams")]
            if let Some(limits) = download {
                let body = crate::byte_streams::BudgetedBody::download(
                    body,
                    limits,
                    lifecycle
                        .byte_admission
                        .as_ref()
                        .expect("validated byte admission"),
                );
                return ManagedBody::wrap(body, lifecycle, status, deadline, is_head, protocol);
            }
            ManagedBody::wrap(body, lifecycle, status, deadline, is_head, protocol)
        })
    })
}

/// Let the client send what it has for as long as it goes on. Others need the
/// place of the request.
#[cfg(feature = "uploads")]
async fn receive(
    runtime: &RequestRuntime,
    receiving: crate::uploads::Receiving,
    lifecycle: &mut RequestGuard,
    expiry: Option<std::time::SystemTime>,
) -> Response {
    let Some(stall) = runtime.receives else {
        return ApiError::internal().into_response();
    };
    let place = runtime.control.transfer(None);
    lifecycle.release();
    let terms = crate::uploads::Terms {
        place,
        stall,
        draining: runtime.control.draining.clone(),
    };
    let left = expiry.map(|expiry| {
        expiry
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default()
    });
    let received = async {
        tokio::select! {
            biased;
            () = tokio::time::sleep(left.unwrap_or_default()), if left.is_some() => {
                Ok(ApiError::from(crate::auth::AuthorizationError::Expired).into_response())
            }
            response = receiving.run(terms) => Ok(response),
        }
    };
    until_forced(&runtime.control.shutdown, received)
        .await
        .unwrap_or_else(|_| cancelled_error().into_response())
}

#[cfg(feature = "files")]
pub(crate) fn transfers_busy() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "file_transfers_busy",
        "Too many files are being sent.",
    )
    .with_retry_after(Duration::from_secs(5))
}

/// What Tokio takes for never, too.
#[cfg(feature = "files")]
fn far_future() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(86400 * 365 * 30)
}

#[cfg(feature = "files")]
enum FileOutcome {
    Answered,
    /// By a task of its own.
    Sends,
    /// Reading took longer than the request may.
    Late,
    /// The application ended.
    Cut,
}

/// Answer what the request asks of the file a handler chose, and tell whether it
/// is sent by the limits of files from here on.
#[cfg(feature = "files")]
async fn file_response(
    runtime: &RequestRuntime,
    file: crate::files::FileReply,
    asked: Option<(Box<crate::files::Asked>, crate::files::Limits)>,
    response: Response,
    deadline: tokio::time::Instant,
    id: &str,
) -> (Response, FileOutcome) {
    let Some((asked, limits)) = asked.filter(|_| response.status() == StatusCode::OK) else {
        tracing::error!("file_contract_violation: declare Contract::response_file for the route");
        return (
            normalize_response(ApiError::internal().into_response(), id),
            FileOutcome::Answered,
        );
    };
    let size = file.size();
    let answer = crate::files::answer(file, &asked, response, &runtime.control, limits);
    let mut outcome = FileOutcome::Answered;
    let as_declared = |response: &Response| {
        runtime.response_headers.as_ref().is_none_or(|declared| {
            let status = response.status().as_u16();
            crate::contract::valid_response_headers(declared, status, response.headers())
        })
    };
    let answer = async { Ok(tokio::time::timeout_at(deadline, answer).await) };
    let error = match until_forced(&runtime.control.shutdown, answer).await {
        Ok(Ok(Ok((response, sends)))) => {
            if as_declared(&response) {
                let sends = if sends {
                    FileOutcome::Sends
                } else {
                    FileOutcome::Answered
                };
                return (response, sends);
            }
            ApiError::internal()
        }
        Ok(Ok(Err(error))) => error,
        Ok(Err(_)) => {
            outcome = FileOutcome::Late;
            runtime.limits.deadline_scope.deadline_error()
        }
        Err(_) => {
            outcome = FileOutcome::Cut;
            cancelled_error()
        }
    };
    let mut response = normalize_response(error.into_response(), id);
    if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
        crate::files::unsatisfiable(size, response.headers_mut());
    }
    if !as_declared(&response) {
        response = normalize_response(ApiError::internal().into_response(), id);
    }
    (response, outcome)
}

fn check_principal_expiry(expiry: Option<std::time::SystemTime>) -> ApiResult<()> {
    // Match PrincipalContext::is_current_at: equality is already expired.
    // No principal or a credential without expiration needs no clock read.
    if expiry.is_some_and(|expiry| std::time::SystemTime::now() >= expiry) {
        return Err(crate::auth::AuthorizationError::Expired.into());
    }
    Ok(())
}

#[cfg(any(feature = "grpc", feature = "byte-streams"))]
fn credential_expired_response(runtime: &RequestRuntime) -> Response {
    #[cfg(feature = "grpc")]
    if runtime.grpc.is_some() {
        return crate::grpc::status_response(tonic::Status::unauthenticated("credentials expired"));
    }
    let _ = runtime;
    ApiError::from(crate::auth::AuthorizationError::Expired).into_response()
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
        let (principal, verified_context) = if authenticator.provides_request_context() {
            context
                .run(authenticator.authenticate_request(
                    request.headers(),
                    runtime.csrf_header.as_deref(),
                    context,
                ))
                .await
                .map_err(|error| operation_response(error, deadline_scope))?
                .map_err(|error| {
                    capability_authentication_response(
                        error.into_response(),
                        &authenticator.security_scheme(),
                    )
                })?
                .into_parts()
        } else if let Some(header) = &runtime.csrf_header {
            (
                context
                    .run(authenticator.authenticate_with_csrf(request.headers(), header, context))
                    .await
                    .map_err(|error| operation_response(error, deadline_scope))?
                    .map_err(|error| {
                        capability_authentication_response(
                            error.into_response(),
                            &authenticator.security_scheme(),
                        )
                    })?,
                None,
            )
        } else {
            (
                context
                    .run(authenticator.authenticate(request.headers(), context))
                    .await
                    .map_err(|error| operation_response(error, deadline_scope))?
                    .map_err(|error| {
                        authentication_response(error, authenticator.security_scheme())
                    })?,
                None,
            )
        };
        principal.check_validity().map_err(|_| {
            authentication_response(
                AuthenticationError::InvalidCredentials,
                authenticator.security_scheme(),
            )
        })?;
        // Authentication failures retain their 401 priority. The single adapter
        // call verifies the session and its CSRF binding; the runtime still
        // enforces the declared shape before authorization or handler dispatch,
        // including when a custom adapter claims capability but omits this check.
        if let Some(header) = &runtime.csrf_header {
            let mut values = request.headers().get_all(header.as_ref()).iter();
            let valid = values.next().is_some_and(|value| {
                !value.as_bytes().is_empty()
                    && value.as_bytes().len() <= 8192
                    && value.to_str().is_ok()
            }) && values.next().is_none();
            if !valid {
                return Err(forbidden_response());
            }
        }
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
        if let Some(verified_context) = verified_context {
            request.extensions_mut().insert(verified_context);
        }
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

fn capability_authentication_response(
    mut response: Response,
    scheme: &crate::SecurityScheme,
) -> Response {
    if response.status() == StatusCode::UNAUTHORIZED
        && !response.headers().contains_key(header::WWW_AUTHENTICATE)
    {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            crate::auth::authentication_challenge(scheme),
        );
    }
    response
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
    .interrupted(crate::error::Interruption::Cancelled)
}

/// Owns terminal signalling even if the outer service future is dropped before
/// a response exists. Cancellation says nothing about completed external writes.
struct RequestGuard {
    started: tokio::time::Instant,
    cancellation: RequestCancellation,
    trace: Option<TraceCapture>,
    span: tracing::Span,
    metrics: Option<OperationObservation>,
    finished: bool,
    lease: Option<BudgetLease>,
    #[cfg(feature = "operations")]
    shared_lease: Option<Arc<CallLease>>,
    #[cfg(feature = "byte-streams")]
    byte_admission: Option<crate::byte_streams::ByteAdmission>,
    shutdown: Arc<RequestShutdown>,
    #[cfg(feature = "grpc")]
    grpc_code: Option<tonic::Code>,
}

impl RequestGuard {
    fn finish(&mut self, status: StatusCode, outcome: &'static str) {
        self.cancellation.cancel();
        if let Some(metrics) = self.metrics.take() {
            let measured = match outcome {
                "cancelled" => OperationOutcome::Cancelled,
                "deadline_exceeded" => OperationOutcome::Deadline,
                "rejected" => OperationOutcome::Rejected,
                "body_error" => OperationOutcome::ServerError,
                "credentials_expired" => OperationOutcome::ClientError,
                _ if status.is_server_error() => OperationOutcome::ServerError,
                _ if status.is_client_error() => OperationOutcome::ClientError,
                _ => OperationOutcome::Success,
            };
            #[cfg(feature = "grpc")]
            let measured = self.grpc_code.map(crate::grpc::outcome).unwrap_or(measured);
            metrics.finish(measured);
        }
        if let Some(trace) = &self.trace {
            trace.record("request", outcome);
        }
        tracing::info!(
            parent: &self.span,
            status = status.as_u16(),
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            outcome,
            "api_request_finished",
        );
        #[cfg(feature = "grpc")]
        if let Some(code) = self.grpc_code {
            tracing::info!(parent: &self.span, grpc_status = code as i32, "grpc_request_finished");
        }
        self.finished = true;
        self.release();
    }

    fn release(&mut self) {
        #[cfg(feature = "byte-streams")]
        drop(self.byte_admission.take());
        #[cfg(feature = "operations")]
        drop(self.shared_lease.take());
        drop(self.lease.take());
        // Notify even after rejected partial admission: it may have released
        // the last global permit while a drain caller was already waiting.
        // Only a closed admission gate can have drain waiters. Check after
        // releasing permits so a concurrent closer either observes the
        // returned capacity or receives our notification.
        if self.shutdown.permits.is_closed() {
            self.shutdown.settled.notify_waiters();
        }
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.cancellation.cancel();
            if let Some(metrics) = self.metrics.take() {
                metrics.finish(OperationOutcome::Cancelled);
            }
            if let Some(trace) = &self.trace {
                trace.record("request", "dropped");
            }
            tracing::info!(
                parent: &self.span,
                elapsed_ms = self.started.elapsed().as_millis() as u64,
                outcome = "dropped",
                "api_request_finished",
            );
            self.release();
        }
    }
}

// One shared owner for drain notification and forced cancellation. Admission
// always closes before force, so an open gate excludes forced shutdown
// without locking the cancellation tree on each ready frame.
struct RequestShutdown {
    permits: Arc<Semaphore>,
    settled: Notify,
    forced: CancellationToken,
    /// Files under way in either direction.
    #[cfg(feature = "files")]
    transfers: std::sync::atomic::AtomicUsize,
}

impl RequestShutdown {
    fn is_forced(&self) -> bool {
        self.permits.is_closed() && self.forced.is_cancelled()
    }
}

/// The admission of one operation call. It occupies the application, profile
/// and operation capacity until its last holder is gone: the transport while
/// the function runs, and any work the function handed over. Dropping it wakes
/// an application drain exactly like a finished request.
#[cfg(feature = "operations")]
pub(crate) struct CallLease {
    lease: Option<BudgetLease>,
    // An HTTP route holds the application and profile permits; the handler
    // adds the operation's own.
    operation: std::sync::OnceLock<tokio::sync::OwnedSemaphorePermit>,
    /// Its turn among the calls of a connection that run in order.
    #[cfg(feature = "websocket")]
    turn: std::sync::OnceLock<tokio::sync::OwnedMutexGuard<()>>,
    shutdown: Arc<RequestShutdown>,
}

#[cfg(feature = "operations")]
impl CallLease {
    fn new(lease: Option<BudgetLease>, shutdown: Arc<RequestShutdown>) -> Self {
        Self {
            lease,
            operation: std::sync::OnceLock::new(),
            #[cfg(feature = "websocket")]
            turn: std::sync::OnceLock::new(),
            shutdown,
        }
    }

    pub(crate) fn hold(&self, permit: Option<tokio::sync::OwnedSemaphorePermit>) {
        if let Some(permit) = permit {
            let _ = self.operation.set(permit);
        }
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn hold_turn(&self, turn: tokio::sync::OwnedMutexGuard<()>) {
        let _ = self.turn.set(turn);
    }
}

#[cfg(feature = "operations")]
impl Drop for CallLease {
    fn drop(&mut self) {
        drop(self.operation.take());
        drop(self.lease.take());
        if self.shutdown.permits.is_closed() {
            self.shutdown.settled.notify_waiters();
        }
    }
}

/// A file on its way to a client, which an ending application waits for as for a
/// request.
#[cfg(feature = "files")]
pub(crate) struct TransferPlace {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    shutdown: Arc<RequestShutdown>,
}

#[cfg(feature = "files")]
impl Drop for TransferPlace {
    fn drop(&mut self) {
        drop(self.permit.take());
        let counted = &self.shutdown.transfers;
        counted.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if self.shutdown.permits.is_closed() {
            self.shutdown.settled.notify_waiters();
        }
    }
}

/// The existing global admission semaphore also owns in-flight response bodies.
/// All drain callers share the first absolute cutoff; no caller renews it.
#[derive(Clone)]
pub(crate) struct RequestControl {
    pub(crate) permits: Arc<Semaphore>,
    capacity: usize,
    shutdown: Arc<RequestShutdown>,
    pub(crate) draining: CancellationToken,
    #[cfg(feature = "files")]
    transfers: Arc<Semaphore>,
    deadlines: Arc<Mutex<Option<(tokio::time::Instant, tokio::time::Instant)>>>,
}

impl RequestControl {
    pub(crate) fn new(capacity: usize) -> Self {
        let permits = Arc::new(Semaphore::new(capacity));
        Self {
            shutdown: Arc::new(RequestShutdown {
                permits: permits.clone(),
                settled: Notify::new(),
                forced: CancellationToken::new(),
                #[cfg(feature = "files")]
                transfers: Default::default(),
            }),
            permits,
            capacity,
            draining: CancellationToken::new(),
            #[cfg(feature = "files")]
            transfers: Arc::new(Semaphore::new(0)),
            deadlines: Arc::new(Mutex::new(None)),
        }
    }

    #[cfg(feature = "operations")]
    pub(crate) fn admit_call(&self, budget: &RequestBudget) -> ApiResult<CallLease> {
        // Exists before acquisition: a partly admitted, then refused call may
        // return the last permit while a drain is already waiting.
        let mut admission = CallLease::new(None, self.shutdown.clone());
        admission.lease = Some(budget.try_acquire(None)?);
        Ok(admission)
    }

    pub(crate) fn force(&self) {
        self.permits.close();
        self.shutdown.forced.cancel();
    }

    pub(crate) fn is_forced(&self) -> bool {
        self.shutdown.is_forced()
    }

    pub(crate) fn forced_waiter(&self) -> WaitForCancellationFutureOwned {
        self.shutdown.forced.clone().cancelled_owned()
    }

    pub(crate) fn begin_drain(
        &self,
        grace: Duration,
        abort: Duration,
    ) -> (tokio::time::Instant, tokio::time::Instant) {
        self.permits.close();
        self.draining.cancel();
        let mut deadlines = self
            .deadlines
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *deadlines.get_or_insert_with(|| {
            let now = tokio::time::Instant::now();
            let grace = now.checked_add(grace).unwrap_or(now);
            (grace, grace.checked_add(abort).unwrap_or(now))
        })
    }

    #[cfg(feature = "files")]
    pub(crate) fn with_transfers(mut self, count: usize) -> Self {
        self.transfers = Arc::new(Semaphore::new(count));
        self
    }

    /// A place among the files that are sent. A request takes it before it gives
    /// its own back, and may still do so while the application ends.
    #[cfg(feature = "files")]
    pub(crate) fn try_transfer(&self) -> Option<TransferPlace> {
        let permit = self.transfers.clone().try_acquire_owned().ok()?;
        Some(self.transfer(Some(permit)))
    }

    /// One whose number something else bounds.
    #[cfg(feature = "files")]
    pub(crate) fn transfer(
        &self,
        permit: Option<tokio::sync::OwnedSemaphorePermit>,
    ) -> TransferPlace {
        let counted = &self.shutdown.transfers;
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        TransferPlace {
            permit,
            shutdown: self.shutdown.clone(),
        }
    }

    pub(crate) fn active(&self) -> usize {
        // Requests first: one that becomes a transfer in between counts twice,
        // not never.
        let requests = self
            .capacity
            .saturating_sub(self.permits.available_permits());
        #[cfg(feature = "files")]
        let requests = requests
            + self
                .shutdown
                .transfers
                .load(std::sync::atomic::Ordering::SeqCst);
        requests
    }

    async fn settled(&self) {
        loop {
            let notified = self.shutdown.settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.active() == 0 {
                return;
            }
            notified.await;
        }
    }

    /// Gives the requests and connections that were left when the time was over,
    /// if a client lost its connection by that or a request did not even end
    /// then. Whoever forced the end earlier has reported the first case.
    pub(crate) async fn drain(
        &self,
        grace: Duration,
        abort: Duration,
        connections: impl Fn() -> usize,
    ) -> Option<(usize, usize)> {
        let (grace, deadline) = self.begin_drain(grace, abort);
        if self.active() == 0 || tokio::time::timeout_at(grace, self.settled()).await.is_ok() {
            return None;
        }
        let cut_off = (!self.is_forced()).then(|| (self.active(), connections()));
        self.force();
        let settled = self.active() == 0
            || tokio::time::timeout_at(deadline, self.settled())
                .await
                .is_ok();
        match cut_off {
            Some(left) if !settled || left.1 > 0 => Some(left),
            None if !settled => Some((self.active(), connections())),
            _ => None,
        }
    }
}

#[cfg(any(feature = "grpc", feature = "byte-streams", feature = "files"))]
struct BodyProtocol {
    #[cfg(feature = "grpc")]
    grpc: bool,
    credential_expiry: Option<Pin<Box<tokio::time::Sleep>>>,
}

// No protocol field storage or work without either optional feature.
#[cfg(not(any(feature = "grpc", feature = "byte-streams", feature = "files")))]
struct BodyProtocol;

pin_project! {
    /// Preserve every frame, size hint and backpressure without a queue or
    /// eager buffering. The native timer and cancellation waiters share the
    /// body's existing allocation instead of three separate future boxes.
    struct ManagedBody<B> {
        body: Option<B>,
        #[pin]
        deadline: tokio::time::Sleep,
        #[pin]
        cancelled: Option<WaitForCancellationFutureOwned>,
        #[pin]
        forced: Option<WaitForCancellationFutureOwned>,
        lifecycle: RequestGuard,
        status: StatusCode,
        done: bool,
        finish_on_drop: bool,
        protocol: BodyProtocol,
    }

    impl<B> PinnedDrop for ManagedBody<B> {
        fn drop(this: Pin<&mut Self>) {
            if this.finish_on_drop && !this.done {
                // Axum removes HEAD bodies without polling; preserve its
                // native Content-Length and drop the producer first.
                this.finish("completed");
            }
        }
    }
}

impl<B> ManagedBody<B> {
    fn wrap(
        body: B,
        lifecycle: RequestGuard,
        status: StatusCode,
        deadline: tokio::time::Instant,
        finish_on_drop: bool,
        protocol: BodyProtocol,
    ) -> Body
    where
        B: HttpBody<Data = Bytes, Error = axum::Error> + Unpin + Send + 'static,
    {
        Body::new(Self {
            body: Some(body),
            deadline: tokio::time::sleep_until(deadline),
            cancelled: None,
            forced: None,
            lifecycle,
            status,
            done: false,
            finish_on_drop,
            protocol,
        })
    }

    fn interruption(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        register: bool,
    ) -> Option<(&'static str, std::io::ErrorKind)> {
        let mut this = self.project();
        #[cfg(any(feature = "grpc", feature = "byte-streams", feature = "files"))]
        if let Some(expiry) = this.protocol.credential_expiry.as_mut() {
            if expiry.as_mut().poll(cx).is_ready() {
                return Some(("credentials_expired", std::io::ErrorKind::PermissionDenied));
            }
        }
        let cancelled = Some(("cancelled", std::io::ErrorKind::Interrupted));
        if this.lifecycle.cancellation.is_cancelled() || this.lifecycle.shutdown.is_forced() {
            return cancelled;
        }
        if register {
            if this.cancelled.is_none() {
                this.cancelled.set(Some(
                    this.lifecycle.cancellation.token.clone().cancelled_owned(),
                ));
                this.forced.set(Some(
                    this.lifecycle.shutdown.forced.clone().cancelled_owned(),
                ));
            }
            if this.cancelled.as_pin_mut().unwrap().poll(cx).is_ready()
                || this.forced.as_pin_mut().unwrap().poll(cx).is_ready()
            {
                return cancelled;
            }
        }
        if tokio::time::Instant::now() >= this.deadline.deadline()
            || (register && this.deadline.as_mut().poll(cx).is_ready())
        {
            Some(("deadline_exceeded", std::io::ErrorKind::TimedOut))
        } else {
            None
        }
    }

    fn fail(
        self: Pin<&mut Self>,
        outcome: &'static str,
        kind: std::io::ErrorKind,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
        #[cfg(feature = "grpc")]
        if self.protocol.grpc {
            let mut this = self;
            let status = match outcome {
                "credentials_expired" => tonic::Status::unauthenticated("credentials expired"),
                "deadline_exceeded" => tonic::Status::deadline_exceeded("RPC deadline exceeded"),
                "cancelled" => tonic::Status::cancelled("RPC cancelled"),
                _ => tonic::Status::internal("RPC stream failed"),
            };
            this.as_mut().project().lifecycle.grpc_code = Some(status.code());
            let mut headers = HeaderMap::new();
            status
                .add_header(&mut headers)
                .expect("fixed safe gRPC status metadata");
            this.finish(outcome);
            return Poll::Ready(Some(Ok(http_body::Frame::trailers(headers))));
        }
        self.finish(outcome);
        Poll::Ready(Some(Err(axum::Error::new(std::io::Error::new(
            kind,
            "response body interrupted",
        )))))
    }

    fn finish(self: Pin<&mut Self>, outcome: &'static str) {
        let this = self.project();
        *this.done = true;
        // Drop the producer before releasing the resource admission lease.
        *this.body = None;
        this.lifecycle.finish(*this.status, outcome);
    }
}

impl<B> HttpBody for ManagedBody<B>
where
    B: HttpBody<Data = Bytes, Error = axum::Error> + Unpin,
{
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        if self.done {
            return Poll::Ready(None);
        }
        if let Some((outcome, kind)) = self.as_mut().interruption(cx, false) {
            return self.fail(outcome, kind);
        }
        let frame = Pin::new(
            self.as_mut()
                .project()
                .body
                .as_mut()
                .expect("live producer"),
        )
        .poll_frame(cx);
        // A ready producer may cancel its token or spend the remaining budget
        // during its poll. Ready output never wins over those terminal signals.
        if frame.is_ready() {
            if let Some((outcome, kind)) = self.as_mut().interruption(cx, false) {
                return self.fail(outcome, kind);
            }
        }
        match frame {
            Poll::Ready(None) => {
                #[cfg(feature = "grpc")]
                if self.protocol.grpc && self.lifecycle.grpc_code.is_none() {
                    return self.fail("body_error", std::io::ErrorKind::Other);
                }
                self.finish("completed");
                Poll::Ready(None)
            }
            Poll::Ready(Some(Err(error))) => {
                #[cfg(feature = "grpc")]
                if self.protocol.grpc {
                    return self.fail("body_error", std::io::ErrorKind::Other);
                }
                self.finish("body_error");
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(Some(Ok(frame))) => {
                #[cfg(feature = "grpc")]
                if self.protocol.grpc {
                    if let Some(trailers) = frame.trailers_ref() {
                        self.as_mut().project().lifecycle.grpc_code = crate::grpc::code(trailers);
                        if self.lifecycle.grpc_code.is_none() {
                            return self.fail("body_error", std::io::ErrorKind::Other);
                        }
                        self.as_mut().finish("completed");
                        return Poll::Ready(Some(Ok(frame)));
                    }
                }
                if self.body.as_ref().expect("live producer").is_end_stream() {
                    #[cfg(feature = "grpc")]
                    if self.protocol.grpc && self.lifecycle.grpc_code.is_none() {
                        return self.fail("body_error", std::io::ErrorKind::Other);
                    }
                    self.finish("completed");
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Pending => {
                // Ready frames need no registered timer or notification waiter.
                // A pending producer must register every wake source and check
                // again: it may have triggered cancellation during its poll.
                if let Some((outcome, kind)) = self.as_mut().interruption(cx, true) {
                    self.fail(outcome, kind)
                } else {
                    Poll::Pending
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }

    fn size_hint(&self) -> http_body::SizeHint {
        if self.done {
            http_body::SizeHint::with_exact(0)
        } else {
            self.body.as_ref().expect("live producer").size_hint()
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

#[cfg(test)]
mod service_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    #[test]
    fn route_policy_storage_is_shared_by_layer_and_service_clones() {
        let pointer = std::mem::size_of::<Arc<RequestPlan>>();
        assert_eq!(std::mem::size_of::<RequestLayer>(), pointer);
        assert_eq!(std::mem::size_of::<RequestService<()>>(), pointer);
    }

    #[cfg(feature = "byte-streams")]
    #[tokio::test]
    async fn upload_slot_drops_captures_and_never_recycles_abandoned_or_large_tasks() {
        let _ = UPLOAD_BOX.with(std::cell::Cell::take);
        let owner = Arc::new(());
        let held = owner.clone();
        let response = WorkerFuture::upload(async move {
            drop(held);
            StatusCode::OK
        })
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(Arc::strong_count(&owner), 1);
        UPLOAD_BOX.with(|slot| {
            let completed = slot.take().expect("completed wrapper");
            slot.set(Some(completed));
        });

        let held = owner.clone();
        let mut task = WorkerFuture::upload(async move {
            std::future::pending::<()>().await;
            drop(held);
            StatusCode::OK
        });
        assert!(futures_util::poll!(&mut task).is_pending());
        assert_eq!(Arc::strong_count(&owner), 2);
        drop(task);
        assert_eq!(Arc::strong_count(&owner), 1);
        assert!(UPLOAD_BOX.with(std::cell::Cell::take).is_none());

        let large = [0_u8; 17 * 1024];
        let _ = WorkerFuture::upload(async move {
            std::hint::black_box(&large);
            StatusCode::OK
        })
        .await;
        assert!(UPLOAD_BOX.with(std::cell::Cell::take).is_none());
    }

    #[tokio::test]
    async fn graceful_drain_keeps_work_alive_until_force_wakes_every_owner() {
        let control = RequestControl::new(1);
        let socket = control.forced_waiter();
        let mut socket = std::pin::pin!(socket);
        let mut operation = std::pin::pin!(until_forced::<()>(
            &control.shutdown,
            std::future::pending()
        ));
        control.begin_drain(Duration::from_secs(1), Duration::from_secs(1));
        assert!(control.permits.is_closed());
        assert!(!control.shutdown.is_forced());
        assert!(futures_util::poll!(socket.as_mut()).is_pending());
        assert!(futures_util::poll!(operation.as_mut()).is_pending());
        control.force();
        assert!(control.shutdown.is_forced());
        assert!(futures_util::poll!(socket).is_ready());
        assert!(matches!(
            operation.await,
            Err(crate::core::OperationError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn forced_shutdown_wins_before_dispatch_during_registration_and_on_wake() {
        use crate::core::OperationError;
        let control = RequestControl::new(1);
        control.force();
        let result =
            until_forced::<()>(&control.shutdown, async { panic!("must not dispatch") }).await;
        assert!(matches!(result, Err(OperationError::Cancelled)));

        let control = RequestControl::new(1);
        let result = until_forced::<()>(&control.shutdown, async {
            control.force();
            std::future::pending().await
        })
        .await;
        assert!(matches!(result, Err(OperationError::Cancelled)));

        let control = RequestControl::new(1);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut task = std::pin::pin!(until_forced(&control.shutdown, async {
            Ok(rx.await.unwrap())
        }));
        assert!(futures_util::poll!(task.as_mut()).is_pending());
        tx.send(1_u8).unwrap();
        control.force();
        assert!(matches!(task.await, Err(OperationError::Cancelled)));
    }

    #[test]
    fn correlation_headers_are_independent_slices() {
        let id = *b"12345678-1234-1234-1234-123456789012";
        let parent = crate::TraceContext::new_root().traceparent_bytes();
        let (request, trace) = correlation_headers(id, parent);
        assert_eq!(request.as_bytes(), id);
        drop(request);
        assert_eq!(trace.as_bytes(), parent);
        let (request, _) = correlation_headers(id, parent);
        assert_eq!(request.as_bytes(), id);
    }

    #[test]
    fn capability_challenges_preserve_headers_and_other_error_statuses() {
        let scheme = crate::SecurityScheme::Cookie {
            name: "__Host-fixture".into(),
        };
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Session realm=fixture"),
        );
        let response = capability_authentication_response(response, &scheme);
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            "Session realm=fixture"
        );
        assert_eq!(
            response
                .headers()
                .get_all(header::WWW_AUTHENTICATE)
                .iter()
                .count(),
            1
        );
        for (scheme, expected) in [
            (scheme, "Session"),
            (crate::SecurityScheme::Bearer, "Bearer"),
            (
                crate::SecurityScheme::ApiKeyHeader {
                    name: "x-fixture-key".into(),
                },
                "ApiKey",
            ),
        ] {
            let response = capability_authentication_response(
                StatusCode::UNAUTHORIZED.into_response(),
                &scheme,
            );
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], expected);
            for status in [StatusCode::FORBIDDEN, StatusCode::SERVICE_UNAVAILABLE] {
                let response = capability_authentication_response(status.into_response(), &scheme);
                assert_eq!(response.status(), status);
                assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
            }
        }
    }

    // Readiness belongs to an instance, not its clones. Real Tower services
    // may reserve capacity in poll_ready, so calling a fresh clone is invalid.
    struct ReadyRequired {
        ready: bool,
        calls: Arc<AtomicUsize>,
    }

    impl Clone for ReadyRequired {
        fn clone(&self) -> Self {
            Self {
                ready: false,
                calls: self.calls.clone(),
            }
        }
    }

    impl Service<Request> for ReadyRequired {
        type Response = Response;
        type Error = Infallible;
        type Future = std::future::Ready<Result<Response, Infallible>>;

        fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
            self.ready = true;
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _: Request) -> Self::Future {
            assert!(std::mem::replace(&mut self.ready, false));
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok("ready".into_response()))
        }
    }

    #[cfg(feature = "schema-validation")]
    #[tokio::test]
    async fn coordinator_schema_passthrough_keeps_contracts_and_body_ownership() {
        use crate::{Contract, Endpoint, HttpMethod, SchemaValidation};
        use serde_json::json;

        for (contract, content_type, expected, dispatched) in [
            (Contract::default(), None, StatusCode::OK, true),
            (
                Contract::default().optional_request_json(json!({"type":"string"})),
                None,
                StatusCode::OK,
                true,
            ),
            (
                Contract::default().request_json(json!({"type":"string"})),
                None,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                false,
            ),
            (
                Contract::default().optional_request_json(json!({"type":"string"})),
                Some("text/plain"),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                false,
            ),
            (
                Contract::default().optional_request_json(json!({"type":"string"})),
                Some("application/json"),
                StatusCode::BAD_REQUEST,
                false,
            ),
            (
                Contract::default().response_json(json!({"type":"string"})),
                None,
                StatusCode::INTERNAL_SERVER_ERROR,
                true,
            ),
            (
                Contract::default().response(200, "application/json", json!({"type":"string"})),
                None,
                StatusCode::INTERNAL_SERVER_ERROR,
                true,
            ),
        ] {
            let endpoint =
                Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200).contract(contract);
            let validation = Arc::new(
                crate::schema_validation::PreparedValidation::new(
                    &endpoint,
                    SchemaValidation::default(),
                    &mut None,
                )
                .unwrap(),
            );
            let control = RequestControl::new(1);
            let runtime = RequestRuntime {
                limits: ResolvedLimits {
                    timeout: Duration::from_secs(10),
                    max_body_bytes: 64,
                    endpoint_concurrency: None,
                    deadline_scope: BudgetScope::Global,
                },
                clients: None,
                budget: RequestBudget::new(control.permits.clone(), None, None),
                control: control.clone(),
                access: Access::Public,
                authorizer: None,
                authenticator: None,
                authorization: None,
                csrf_header: None,
                redirect_status: None,
                protocol_transition: false,
                private_no_store: false,
                errors: None,
                response_headers: None,
                metrics: None,
                deprecation: None,
                headers: None,
                #[cfg(feature = "byte-streams")]
                bytes: None,
                #[cfg(feature = "files")]
                files: None,
                #[cfg(feature = "uploads")]
                receives: None,
                #[cfg(feature = "grpc")]
                grpc: None,
                #[cfg(any(feature = "websocket", feature = "sse"))]
                connection: None,
                #[cfg(any(feature = "websocket", feature = "sse"))]
                connection_success: None,
                schema_validation: Some(validation),
                #[cfg(feature = "traffic")]
                traffic: None,
            };
            let calls = Arc::new(AtomicUsize::new(0));
            let mut service = RequestLayer::new(runtime).layer(ReadyRequired {
                ready: false,
                calls: calls.clone(),
            });
            let mut request = Request::builder().method("POST").uri("/items");
            if let Some(content_type) = content_type {
                request = request.header(axum::http::header::CONTENT_TYPE, content_type);
            }
            let response = service
                .ready()
                .await
                .unwrap()
                .call(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            assert_eq!(calls.load(Ordering::SeqCst), usize::from(dispatched));
            let body = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            if expected == StatusCode::OK {
                assert_eq!(body.as_ref(), b"ready");
            }
            assert_eq!(control.active(), 0);
        }
    }

    #[tokio::test]
    async fn coordinator_calls_ready_instance_and_owns_capacity_through_body() {
        let control = RequestControl::new(1);
        let runtime = RequestRuntime {
            limits: ResolvedLimits {
                timeout: Duration::from_secs(10),
                max_body_bytes: 64,
                endpoint_concurrency: None,
                deadline_scope: BudgetScope::Global,
            },
            clients: None,
            budget: RequestBudget::new(control.permits.clone(), None, None),
            control: control.clone(),
            access: Access::Public,
            authorizer: None,
            authenticator: None,
            authorization: None,
            csrf_header: None,
            redirect_status: None,
            protocol_transition: false,
            private_no_store: false,
            errors: None,
            response_headers: None,
            metrics: None,
            deprecation: None,
            headers: None,
            #[cfg(feature = "byte-streams")]
            bytes: None,
            #[cfg(feature = "files")]
            files: None,
            #[cfg(feature = "uploads")]
            receives: None,
            #[cfg(feature = "grpc")]
            grpc: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection_success: None,
            #[cfg(feature = "schema-validation")]
            schema_validation: None,
            #[cfg(feature = "traffic")]
            traffic: None,
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let mut service = RequestLayer::new(runtime).layer(ReadyRequired {
            ready: false,
            calls: calls.clone(),
        });
        let response = service
            .ready()
            .await
            .unwrap()
            .call(Request::new(Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(control.active(), 1);

        let rejected = service
            .ready()
            .await
            .unwrap()
            .call(Request::new(Body::empty()))
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(rejected);
        assert_eq!(control.active(), 1);
        drop(response);
        assert_eq!(control.active(), 0);

        let response = service
            .ready()
            .await
            .unwrap()
            .call(Request::new(Body::empty()))
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"ready");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(control.active(), 0);

        // Successful and rejected requests returned storage, not their
        // handler, request or control ownership. An unpolled call must drop
        // its arguments directly and must never enter the completed slot.
        assert_eq!(Arc::strong_count(&calls), 2);
        let abandoned = service
            .ready()
            .await
            .unwrap()
            .call(Request::new(Body::empty()));
        assert!(DISPATCH_BOX.with(std::cell::Cell::take).is_none());
        drop(abandoned);
        assert!(DISPATCH_BOX.with(std::cell::Cell::take).is_none());
        drop(service);
        assert_eq!(Arc::strong_count(&calls), 1);
    }
}
