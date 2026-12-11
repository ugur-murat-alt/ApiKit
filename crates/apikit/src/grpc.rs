//! Optional native Tonic/Prost transport on the existing APIKit request owner.
//!
//! Generated services retain their native codecs, message streams and trailers.
//! This module supplies registration, the shared operation context and a bounded
//! producer adapter; it is not a gRPC server or a second application lifecycle.
pub use prost;
pub use tonic;

use crate::{
    Access, AppError, AppState, Endpoint, PrincipalContext, RequestCancellation, RoutePolicy,
};
use apikit_core::{OperationContext, OperationError};
use axum::{body::Body, extract::State, http::Request, routing::MethodRouter};
use futures_util::Stream;
use prost::Message;
use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    future::Future,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use tonic::{Code, Status};
use tower::{Service, ServiceExt};
use tracing::Instrument;

/// Service defaults and explicit method overrides. Request limits only tighten
/// the application's existing timeout/concurrency; messages have native limits.
#[derive(Clone)]
pub struct GrpcServicePolicy {
    pub(crate) access: Access,
    pub(crate) route: RoutePolicy,
    pub(crate) decoding: usize,
    pub(crate) encoding: usize,
    pub(crate) profile: Option<String>,
    pub(crate) methods: BTreeMap<String, (Access, RoutePolicy)>,
}

impl GrpcServicePolicy {
    pub fn new(access: Access) -> Self {
        Self {
            access,
            route: RoutePolicy::new(),
            decoding: 1024 * 1024,
            encoding: 1024 * 1024,
            profile: None,
            methods: BTreeMap::new(),
        }
    }

    pub fn message_limits(mut self, decoding_bytes: usize, encoding_bytes: usize) -> Self {
        self.decoding = decoding_bytes;
        self.encoding = encoding_bytes;
        self
    }

    pub fn route_policy(mut self, policy: RoutePolicy) -> Self {
        self.route = policy;
        self
    }

    /// Share an existing named profile's capacity and timeout. Its Access
    /// must agree with every selected method's Access.
    pub fn profile(mut self, name: impl Into<String>) -> Self {
        self.profile = Some(name.into());
        self
    }

    pub fn method(mut self, name: impl Into<String>, access: Access, policy: RoutePolicy) -> Self {
        self.methods.insert(name.into(), (access, policy));
        self
    }
}

/// Actual protobuf method metadata attached to the canonical route registry.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GrpcContract {
    pub endpoint: Endpoint,
    pub service: String,
    pub method: String,
    pub input_type: String,
    pub output_type: String,
    pub client_streaming: bool,
    pub server_streaming: bool,
    pub max_decoding_message_bytes: usize,
    pub max_encoding_message_bytes: usize,
}

pub(crate) struct Registration {
    pub contract: GrpcContract,
    pub descriptor: Arc<[u8]>,
}

/// Register with [`crate::grpc_service!`], which applies both native Tonic
/// message limits to the concrete generated server before type erasure.
pub struct GrpcService {
    pub(crate) descriptor: Arc<[u8]>,
    pub(crate) name: &'static str,
    pub(crate) policy: GrpcServicePolicy,
    pub(crate) router: MethodRouter<AppState>,
}

impl GrpcService {
    #[doc(hidden)]
    pub fn __new<S, F>(descriptor: &[u8], policy: GrpcServicePolicy, factory: F) -> Self
    where
        S: Service<
                Request<Body>,
                Response = axum::http::Response<tonic::body::Body>,
                Error = Infallible,
            > + tonic::server::NamedService
            + Clone
            + Send
            + Sync
            + 'static,
        S::Future: Send,
        F: Fn(AppState, (usize, usize)) -> S + Clone + Send + Sync + 'static,
    {
        let limits = (policy.decoding, policy.encoding);
        // One immutable native generated service per registration. Laziness
        // permits the existing resource-backed AppState without another owner.
        let service = Arc::new(OnceLock::<S>::new());
        let router = axum::routing::post(
            move |State(state): State<AppState>, mut request: Request<Body>| {
                let native = service
                    .get_or_init(|| factory(state.clone(), limits))
                    .clone();
                request.extensions_mut().insert(state);
                async move {
                    match native.oneshot(request).await {
                        Ok(response) => response.map(Body::new),
                        Err(never) => match never {},
                    }
                }
            },
        );
        Self {
            descriptor: Arc::from(descriptor),
            name: S::NAME,
            policy,
            router,
        }
    }

    pub(crate) fn methods(&self) -> Result<Vec<prost_types::MethodDescriptorProto>, AppError> {
        if self.policy.decoding == 0
            || self.policy.encoding == 0
            || self.policy.decoding > 64 * 1024 * 1024
            || self.policy.encoding > 64 * 1024 * 1024
        {
            return Err(invalid("gRPC message limits must be in 1..=64 MiB"));
        }
        let set = decode_descriptor(&self.descriptor)?;
        let mut found = None;
        let mut messages = BTreeSet::new();
        fn collect(
            prefix: &str,
            values: &[prost_types::DescriptorProto],
            names: &mut BTreeSet<String>,
        ) -> Result<(), AppError> {
            for value in values {
                let name = value
                    .name
                    .as_deref()
                    .ok_or_else(|| invalid("gRPC message has no name"))?;
                if !identifier(name) {
                    return Err(invalid("invalid gRPC message name"));
                }
                let name = format!("{prefix}.{name}");
                if !names.insert(name.clone()) {
                    return Err(invalid("duplicate gRPC message"));
                }
                collect(&name, &value.nested_type, names)?;
            }
            Ok(())
        }
        for file in &set.file {
            let package = file.package.as_deref().unwrap_or("");
            if !package.is_empty() && !package.split('.').all(identifier) {
                return Err(invalid("invalid gRPC package"));
            }
            collect(package, &file.message_type, &mut messages)?;
            for service in &file.service {
                let name = service
                    .name
                    .as_deref()
                    .ok_or_else(|| invalid("gRPC service has no name"))?;
                if !identifier(name) {
                    return Err(invalid("invalid gRPC service name"));
                }
                let full = if package.is_empty() {
                    name.to_owned()
                } else {
                    format!("{package}.{name}")
                };
                if full == self.name && found.replace(service.method.clone()).is_some() {
                    return Err(invalid("duplicate gRPC service"));
                }
            }
        }
        let methods =
            found.ok_or_else(|| invalid("generated gRPC service is absent from descriptor"))?;
        if methods.is_empty() || methods.len() > 1024 {
            return Err(invalid("invalid gRPC method count"));
        }
        let mut names = BTreeSet::new();
        for method in &methods {
            let name = method
                .name
                .as_deref()
                .ok_or_else(|| invalid("gRPC method has no name"))?;
            if !identifier(name) || !names.insert(name.to_owned()) {
                return Err(invalid("invalid or duplicate gRPC method"));
            }
            for message in [&method.input_type, &method.output_type] {
                let name = message.as_deref().unwrap_or("");
                // Names from protoc are absolute; keep that distinction when
                // resolving the no-package case as well.
                let resolved = name.strip_prefix('.').unwrap_or(name);
                if !messages.contains(resolved) && !messages.contains(name) {
                    return Err(invalid("gRPC method refers to an unknown protobuf message"));
                }
            }
        }
        if self.policy.methods.keys().any(|name| !names.contains(name)) {
            return Err(invalid("gRPC policy names an unknown method"));
        }
        Ok(methods)
    }
}

fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn invalid(message: &'static str) -> AppError {
    AppError::Invalid(message.into())
}

pub(crate) fn decode_descriptor(bytes: &[u8]) -> Result<prost_types::FileDescriptorSet, AppError> {
    if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
        return Err(invalid("gRPC descriptor must be in 1..=8 MiB"));
    }
    let set = prost_types::FileDescriptorSet::decode(bytes)
        .map_err(|_| invalid("invalid gRPC protobuf descriptor"))?;
    let mut files = BTreeSet::new();
    for file in &set.file {
        let name = file
            .name
            .as_deref()
            .ok_or_else(|| invalid("gRPC descriptor file has no name"))?;
        if name.is_empty() || !files.insert(name) {
            return Err(invalid("duplicate or empty gRPC descriptor file"));
        }
    }
    for file in &set.file {
        if file
            .dependency
            .iter()
            .any(|name| !files.contains(name.as_str()))
        {
            return Err(invalid("gRPC descriptor set must include imports"));
        }
    }
    Ok(set)
}

/// Prost's schema types discard unknown custom options. Retain the original
/// embedded FileDescriptorProto bytes for exact cross-service conflict checks.
pub(crate) fn descriptor_files(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, AppError> {
    #[derive(Message)]
    struct RawSet {
        #[prost(bytes = "vec", repeated, tag = "1")]
        files: Vec<Vec<u8>>,
    }
    decode_descriptor(bytes)?;
    let raw = RawSet::decode(bytes).map_err(|_| invalid("invalid gRPC protobuf descriptor"))?;
    let mut files = BTreeMap::new();
    for bytes in raw.files {
        let file = prost_types::FileDescriptorProto::decode(bytes.as_slice())
            .map_err(|_| invalid("invalid gRPC protobuf file"))?;
        files.insert(file.name.expect("validated filename"), bytes);
    }
    Ok(files)
}

/// Apply generated-server native message bounds, retaining all other Tonic
/// settings selected by the application. The factory must be synchronous and
/// use registered resources; it must not create unmanaged background workers.
#[macro_export]
macro_rules! grpc_service {
    ($descriptor:expr, $policy:expr, $factory:expr $(,)?) => {{
        let factory = $factory;
        $crate::grpc::GrpcService::__new($descriptor, $policy, move |state, limits| {
            (factory)(state)
                .max_decoding_message_size(limits.0)
                .max_encoding_message_size(limits.1)
        })
    }};
}

#[derive(Clone)]
pub(crate) struct RpcMetadata {
    pub path: Arc<str>,
    pub max_encoding: usize,
}

/// Verified per-RPC view of the existing application/request contexts.
#[derive(Clone)]
pub struct GrpcContext {
    state: AppState,
    principal: Option<PrincipalContext>,
    operation: OperationContext,
    cancellation: RequestCancellation,
    metadata: RpcMetadata,
}

impl GrpcContext {
    pub fn from_request<T>(request: &tonic::Request<T>) -> Result<Self, Status> {
        let extensions = request.extensions();
        Ok(Self {
            state: extensions
                .get::<AppState>()
                .cloned()
                .ok_or_else(missing_context)?,
            principal: extensions.get::<PrincipalContext>().cloned(),
            operation: extensions
                .get::<OperationContext>()
                .cloned()
                .ok_or_else(missing_context)?,
            cancellation: extensions
                .get::<RequestCancellation>()
                .cloned()
                .ok_or_else(missing_context)?,
            metadata: extensions
                .get::<RpcMetadata>()
                .cloned()
                .ok_or_else(missing_context)?,
        })
    }
    pub fn state(&self) -> &AppState {
        &self.state
    }
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal.as_ref()
    }
    pub fn operation(&self) -> &OperationContext {
        &self.operation
    }
    pub fn method(&self) -> &str {
        &self.metadata.path
    }
    pub fn cancellation(&self) -> &RequestCancellation {
        &self.cancellation
    }

    pub async fn run<T>(
        &self,
        future: impl Future<Output = Result<T, Status>>,
    ) -> Result<T, Status> {
        self.check()?;
        let result = self
            .operation
            .run(future)
            .await
            .map_err(operation_status)??;
        self.check()?;
        Ok(result)
    }

    fn check(&self) -> Result<(), Status> {
        self.operation.check().map_err(operation_status)?;
        if self
            .principal
            .as_ref()
            .is_some_and(|p| p.check_validity().is_err())
        {
            return Err(Status::unauthenticated("credentials expired"));
        }
        Ok(())
    }

    /// The producer belongs to the existing TaskSupervisor and the queue is
    /// bounded in messages. The byte bound is capacity * native encoding limit.
    /// Producer completion is a separate oneshot, so a panic cannot look like
    /// a successful empty stream. Drop cancels the producer's child operation.
    pub fn spawn_stream<T, F, Fut>(
        &self,
        capacity: usize,
        producer: F,
    ) -> Result<GrpcStream<T>, Status>
    where
        T: Message + Send + 'static,
        F: FnOnce(GrpcSender<T>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), Status>> + Send + 'static,
    {
        self.check()?;
        if capacity == 0 || capacity > 1024 {
            return Err(Status::invalid_argument(
                "stream capacity must be in 1..=1024",
            ));
        }
        if capacity
            .checked_mul(self.metadata.max_encoding)
            .is_none_or(|bytes| bytes > 64 * 1024 * 1024)
        {
            return Err(Status::resource_exhausted(
                "encoded stream queue budget exceeds 64 MiB",
            ));
        }
        let (tx, rx) = mpsc::channel(capacity);
        let (done_tx, done_rx) = oneshot::channel();
        let cancellation = self.cancellation.child_token();
        let child = cancellation.clone();
        let context = self.clone();
        let max_message = self.metadata.max_encoding;
        let span = tracing::Span::current();
        // The shared operation owns the deadline. A second supervisor timer at
        // that exact instant would race the native DEADLINE_EXCEEDED result and
        // incorrectly report an ordinary expired RPC as a failed application task.
        self.state
            .tasks()
            .spawn_named("grpc stream", move |supervised| {
                async move {
                let _cancel_on_exit = child.clone().drop_guard();
                let sender = GrpcSender {
                    sender: tx,
                    context: context.clone(),
                    cancellation: child.clone(),
                    max_message,
                };
                let result = tokio::select! {
                    biased;
                    _ = supervised.cancelled() => Err(Status::cancelled("application stopping")),
                    _ = child.cancelled() => Err(Status::cancelled("stream cancelled")),
                    result = context.run(producer(sender)) => result,
                };
                let _ = done_tx.send(result);
                Ok(())
            }.instrument(span)
            })
            .map_err(|error| match error {
                apikit_core::SpawnError::Capacity => {
                    Status::resource_exhausted("task capacity exceeded")
                }
                apikit_core::SpawnError::DeadlineElapsed => {
                    Status::deadline_exceeded("RPC deadline exceeded")
                }
                _ => Status::unavailable("task admission unavailable"),
            })?;
        Ok(GrpcStream {
            receiver: rx,
            completion: Some(done_rx),
            terminal: None,
            cancellation,
            done: false,
        })
    }
}

fn missing_context() -> Status {
    Status::internal("managed gRPC context unavailable")
}

pub struct GrpcSender<T> {
    sender: mpsc::Sender<T>,
    context: GrpcContext,
    cancellation: tokio_util::sync::CancellationToken,
    max_message: usize,
}

impl<T: Message> GrpcSender<T> {
    pub async fn send(&self, message: T) -> Result<(), Status> {
        if message.encoded_len() > self.max_message {
            return Err(Status::resource_exhausted("outbound message exceeds limit"));
        }
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(Status::cancelled("stream cancelled")),
            result = self.context.run(async {
                self.sender.send(message).await.map_err(|_| Status::cancelled("stream receiver closed"))
            }) => result,
        }
    }
}

pub struct GrpcStream<T> {
    receiver: mpsc::Receiver<T>,
    completion: Option<oneshot::Receiver<Result<(), Status>>>,
    terminal: Option<Result<(), Status>>,
    cancellation: tokio_util::sync::CancellationToken,
    done: bool,
}

impl<T> Drop for GrpcStream<T> {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl<T> Stream for GrpcStream<T> {
    type Item = Result<T, Status>;
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        if let Some(completion) = &mut this.completion {
            if let Poll::Ready(result) = Pin::new(completion).poll(cx) {
                this.completion = None;
                this.terminal =
                    Some(result.unwrap_or_else(|_| {
                        Err(Status::internal("stream producer did not complete"))
                    }));
                // An escaped sender must not hide producer completion/panic.
                // Closing retains already accepted messages before the trailer.
                this.receiver.close();
            }
        }
        match this.receiver.poll_recv(cx) {
            Poll::Ready(Some(message)) => Poll::Ready(Some(Ok(message))),
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => match this.terminal.take() {
                None => Poll::Pending,
                Some(result) => {
                    this.done = true;
                    match result {
                        Ok(()) => Poll::Ready(None),
                        Err(status) => Poll::Ready(Some(Err(status))),
                    }
                }
            },
        }
    }
}

pub fn operation_status(error: OperationError) -> Status {
    match error {
        OperationError::Cancelled => Status::cancelled("RPC cancelled"),
        OperationError::Deadline => Status::deadline_exceeded("RPC deadline exceeded"),
    }
}

/// Safe native status mapping; raw verifier/backend errors never enter trailers.
pub fn authorization_status(error: crate::auth::AuthorizationError) -> Status {
    match error {
        crate::auth::AuthorizationError::Unauthenticated
        | crate::auth::AuthorizationError::Expired => {
            Status::unauthenticated("valid credentials required")
        }
        _ => Status::permission_denied("access denied"),
    }
}

pub(crate) fn status_response(status: Status) -> axum::response::Response {
    status.into_http::<tonic::body::Body>().map(Body::new)
}

/// A grpc-timeout can only tighten the existing absolute operation deadline.
pub(crate) fn timeout(headers: &axum::http::HeaderMap) -> Result<Option<Duration>, Status> {
    let mut values = headers.get_all("grpc-timeout").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(Status::invalid_argument("ambiguous grpc-timeout"));
    }
    let text = value
        .to_str()
        .map_err(|_| Status::invalid_argument("invalid grpc-timeout"))?;
    if !(2..=9).contains(&text.len()) {
        return Err(Status::invalid_argument("invalid grpc-timeout"));
    }
    let (digits, unit) = text.split_at(text.len() - 1);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Status::invalid_argument("invalid grpc-timeout"));
    }
    let number: u64 = digits
        .parse()
        .map_err(|_| Status::invalid_argument("invalid grpc-timeout"))?;
    let duration = match unit {
        "H" => Duration::from_secs(number * 3600),
        "M" => Duration::from_secs(number * 60),
        "S" => Duration::from_secs(number),
        "m" => Duration::from_millis(number),
        "u" => Duration::from_micros(number),
        "n" => Duration::from_nanos(number),
        _ => return Err(Status::invalid_argument("invalid grpc-timeout")),
    };
    Ok(Some(duration))
}

pub(crate) fn validate_request(request: &Request<Body>) -> Result<Option<Duration>, Status> {
    if request.version() != axum::http::Version::HTTP_2 {
        return Err(Status::invalid_argument("gRPC requires HTTP/2"));
    }
    let mut content_types = request
        .headers()
        .get_all(axum::http::header::CONTENT_TYPE)
        .iter();
    let valid = content_types
        .next()
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            matches!(
                v.split(';').next().map(str::trim),
                Some("application/grpc" | "application/grpc+proto")
            )
        });
    if !valid || content_types.next().is_some() {
        return Err(Status::invalid_argument(
            "protobuf gRPC content type required",
        ));
    }
    timeout(request.headers())
}

pub(crate) fn outcome(code: Code) -> crate::metrics::OperationOutcome {
    use crate::metrics::OperationOutcome as O;
    match code {
        Code::Ok => O::Success,
        Code::Cancelled => O::Cancelled,
        Code::DeadlineExceeded => O::Deadline,
        Code::ResourceExhausted => O::Rejected,
        Code::Unknown | Code::Internal | Code::Unavailable | Code::DataLoss => O::ServerError,
        _ => O::ClientError,
    }
}

pub(crate) fn code(headers: &axum::http::HeaderMap) -> Option<Code> {
    headers
        .get("grpc-status")
        .map(|value| Code::from_bytes(value.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn grpc_timeout_preserves_units_and_rejects_ambiguous_or_malformed_metadata() {
        let mut headers = HeaderMap::new();
        assert_eq!(timeout(&headers).unwrap(), None);
        for (text, expected) in [
            ("1H", Duration::from_secs(3600)),
            ("2M", Duration::from_secs(120)),
            ("3S", Duration::from_secs(3)),
            ("4m", Duration::from_millis(4)),
            ("5u", Duration::from_micros(5)),
            ("6n", Duration::from_nanos(6)),
            ("0n", Duration::ZERO),
            ("99999999H", Duration::from_secs(359_999_996_400)),
        ] {
            headers.insert("grpc-timeout", HeaderValue::from_str(text).unwrap());
            assert_eq!(timeout(&headers).unwrap(), Some(expected));
        }
        for text in ["", "m", "-1S", "1s", "123456789n", "1.0S", "1m,2m", " 1S"] {
            headers.insert("grpc-timeout", HeaderValue::from_str(text).unwrap());
            assert_eq!(timeout(&headers).unwrap_err().code(), Code::InvalidArgument);
        }
        headers.insert("grpc-timeout", HeaderValue::from_static("1S"));
        headers.append("grpc-timeout", HeaderValue::from_static("2S"));
        assert_eq!(timeout(&headers).unwrap_err().code(), Code::InvalidArgument);
    }

    #[test]
    fn only_native_http2_protobuf_requests_enter_the_generated_codec() {
        let request = |version, content_type| {
            Request::builder()
                .version(version)
                .header("content-type", content_type)
                .body(Body::empty())
                .unwrap()
        };
        for content_type in ["application/grpc", "application/grpc+proto"] {
            assert!(validate_request(&request(axum::http::Version::HTTP_2, content_type)).is_ok());
        }
        for (version, content_type) in [
            (axum::http::Version::HTTP_11, "application/grpc"),
            (axum::http::Version::HTTP_2, "application/json"),
            (axum::http::Version::HTTP_2, "application/grpc-web+proto"),
        ] {
            assert_eq!(
                validate_request(&request(version, content_type))
                    .unwrap_err()
                    .code(),
                Code::InvalidArgument
            );
        }
    }
}
