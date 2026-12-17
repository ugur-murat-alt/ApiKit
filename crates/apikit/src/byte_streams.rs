//! Opaque octets over the existing request owner and declared route contract.
//!
//! Network/body frames are not application records. No queue, detached worker,
//! storage-specific error, compression, encryption or whole-body collection.
use crate::{core::OperationContext, ApiError, ApiResult, ByteStreamContract, PrincipalContext};
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{FromRequest, Request},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use http_body::{Frame, SizeHint};
use std::{
    error::Error,
    future::{poll_fn, Future},
    pin::Pin,
    task::{Context, Poll},
    time::SystemTime,
};

mod capacity;
pub use capacity::ByteCapacityPolicy;
use capacity::{BufferBudget, BytePermit};
pub(crate) use capacity::{ByteAdmission, ByteCapacity};
use std::sync::Arc;

const OCTETS: &str = "application/octet-stream";

fn invalid_body() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_byte_body",
        "The byte transfer did not complete.",
    )
}

fn expired() -> ApiError {
    crate::auth::AuthorizationError::Expired.into()
}

fn check_expiry(expiry: Option<SystemTime>) -> ApiResult<()> {
    if expiry.is_some_and(|expiry| SystemTime::now() >= expiry) {
        return Err(expired());
    }
    Ok(())
}

fn body_error(error: axum::Error) -> ApiError {
    // Tower's native request-body limit may reject an unknown-length body
    // before this extractor sees its next frame. Preserve that typed cause.
    let mut cause: Option<&(dyn Error + 'static)> = Some(&error);
    for _ in 0..8 {
        let Some(error) = cause else {
            break;
        };
        if error.is::<http_body_util::LengthLimitError>() {
            return ApiError::payload_too_large();
        }
        if error.is::<ByteBodyLimitError>() {
            return ApiError::payload_too_large();
        }
        cause = error.source();
    }
    invalid_body()
}

/// An opt-in upload extractor for opaque octets, with an explicit total limit.
///
/// The existing route/app request-body limit still applies and may be stricter.
/// Content-Type must be application/octet-stream, without parameters; encoded
/// content is unsupported. A missing Content-Length means unknown length.
/// Always read to successful EOF before accepting a complete transfer or
/// committing a side effect. A chunk may be empty, split or coalesced; it is
/// never an application record. Returned Bytes own a compact payload and keep
/// their buffer reservation through clones/slices until the final owner drops.
pub struct ByteUpload<const MAX_BYTES: u64> {
    operation: OperationContext,
    frames: UploadFrames,
    failed: bool,
}

struct UploadFrames {
    body: Body,
    expiry: Option<SystemTime>,
    length: Option<u64>,
    received: u64,
    finished: bool,
    limits: ByteStreamContract,
}

#[derive(Clone)]
pub(crate) struct UploadBinding {
    limits: ByteStreamContract,
    borrowed: Option<(Option<u64>, BufferBudget)>,
}

/// Single-pass reader for Api::route_upload. The callback can inspect each
/// slice only during the call. For retained data use ByteUpload::next_chunk.
pub struct BorrowedUpload {
    operation: OperationContext,
    frames: UploadFrames,
    _permit: BytePermit,
}

impl BorrowedUpload {
    pub(crate) fn extract(mut request: Request) -> ApiResult<(axum::http::request::Parts, Self)> {
        let Some(UploadBinding {
            limits,
            borrowed: Some((expected, budget)),
        }) = crate::request::take_upload(&mut request)
        else {
            return Err(contract_error());
        };
        let operation = crate::FromScope::<OperationContext>::from_extensions(request.extensions())
            .ok_or_else(ApiError::internal)?;
        let expiry = request
            .extensions()
            .get::<PrincipalContext>()
            .and_then(PrincipalContext::expires_at);
        operation.check()?;
        check_expiry(expiry)?;
        // The upload window is exclusive. A borrowed chunk cannot outlive
        // its visitor, so one reservation covers every sequential poll.
        let permit = budget
            .try_reserve(limits.max_chunk_bytes)
            .ok_or_else(capacity::capacity_error)?;
        let (parts, body) = request.into_parts();
        Ok((
            parts,
            Self {
                operation,
                frames: UploadFrames {
                    body,
                    expiry,
                    length: expected,
                    received: 0,
                    finished: false,
                    limits,
                },
                _permit: permit,
            },
        ))
    }

    pub fn declared_length(&self) -> Option<u64> {
        self.frames.length
    }

    /// Returns the byte count only after verified EOF. The visitor must be
    /// short and nonblocking. Defer irreversible effects until success.
    pub async fn for_each_chunk(
        mut self,
        mut visit: impl FnMut(&[u8]) -> ApiResult<()>,
    ) -> ApiResult<u64> {
        // Keep pending cancellation/deadline waiters for the whole visit.
        // A ready producer can return many frames without ever yielding,
        // so check authority at each frame boundary as well.
        self.operation
            .run(async {
                while let Some(bytes) = self.frames.read_next(&self.operation).await? {
                    visit(&bytes)?;
                }
                Ok(self.frames.received)
            })
            .await?
    }
}

/// Static route binding. The existing coordinator admits it only after auth.
#[derive(Clone)]
pub(crate) struct ByteRouteRuntime {
    pub capacity: Arc<ByteCapacity>,
    pub borrowed: bool,
    pub request: Option<ByteStreamContract>,
    pub response: Option<ByteStreamContract>,
    pub success: u16,
}

impl ByteRouteRuntime {
    pub(crate) fn admit(
        &self,
        request: &mut Request,
        max_body_bytes: usize,
    ) -> ApiResult<ByteAdmission> {
        let admission = self.capacity.admit(
            request.extensions().get::<PrincipalContext>(),
            self.request.map_or(0, |limits| limits.max_buffer_bytes),
            self.response.map_or(0, |limits| limits.max_buffer_bytes),
        )?;
        if let Some(limits) = self.request {
            let expected_length = validate_upload_headers(request, limits.max_bytes)?;
            if expected_length.is_some_and(|length| length > max_body_bytes as u64) {
                return Err(ApiError::payload_too_large());
            }
            if self.borrowed {
                let mut limits = limits;
                limits.max_bytes = limits.max_bytes.min(max_body_bytes as u64);
                crate::request::bind_upload(
                    request,
                    UploadBinding {
                        limits,
                        borrowed: Some((expected_length, admission.upload())),
                    },
                )?;
                return Ok(admission);
            }
            let operation =
                crate::FromScope::<OperationContext>::from_extensions(request.extensions())
                    .ok_or_else(ApiError::internal)?;
            let expiry = request
                .extensions()
                .get::<PrincipalContext>()
                .and_then(PrincipalContext::expires_at);
            let body = std::mem::replace(request.body_mut(), Body::empty());
            let done = body.is_end_stream() && expected_length.is_none_or(|length| length == 0);
            let upload = BudgetedBody {
                body,
                budget: (!done).then(|| admission.upload()),
                limits,
                received: 0,
                permit: None,
                waiting: None,
                done,
                expected_length,
                allow_trailers: true,
                authority: Some(BodyAuthority::new(operation, expiry)),
            };
            // Keep the native cumulative frame limit, including for raw Body
            // consumers. Erase the two adapters together instead of separately.
            let limit = expected_length.map_or(max_body_bytes, |n| n as usize);
            *request.body_mut() = Body::new(http_body_util::Limited::new(upload, limit));
            crate::request::bind_upload(
                request,
                UploadBinding {
                    limits,
                    borrowed: None,
                },
            )?;
        }
        Ok(admission)
    }

    pub(crate) fn validate_response(&self, response: Response) -> Response {
        if response.status().as_u16() != self.success {
            return if response.extensions().get::<ManagedByteResponse>().is_some() {
                contract_error().into_response()
            } else {
                response
            };
        }
        let Some(limits) = self.response else {
            return if response.extensions().get::<ManagedByteResponse>().is_some() {
                contract_error().into_response()
            } else {
                response
            };
        };
        if !valid_response(&response)
            || response.body().size_hint().lower() > limits.max_bytes
            || response
                .extensions()
                .get::<ManagedByteResponse>()
                .is_some_and(|producer| producer.max_chunk_bytes > limits.max_chunk_bytes)
        {
            return contract_error().into_response();
        }
        if let Some(value) = response.headers().get(header::CONTENT_LENGTH) {
            let length = value.to_str().ok().and_then(|s| s.parse::<u64>().ok());
            if length.is_none()
                || length != response.body().size_hint().exact()
                || length.is_some_and(|length| length > limits.max_bytes)
            {
                return contract_error().into_response();
            }
        }
        response
    }
}

pub(crate) fn contract_error() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "byte_contract_violation",
        "The byte response did not match its declared contract.",
    )
}

pub(crate) fn valid_response(response: &Response) -> bool {
    response.extensions().get::<ManagedByteResponse>().is_some()
        && response
            .headers()
            .get_all(header::CONTENT_TYPE)
            .iter()
            .count()
            == 1
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(OCTETS.as_bytes()))
        && !response.headers().contains_key(header::CONTENT_ENCODING)
        && !response.headers().contains_key(header::CONTENT_RANGE)
        && !response.headers().contains_key(header::TRANSFER_ENCODING)
        && response
            .headers()
            .get_all(header::CONTENT_LENGTH)
            .iter()
            .count()
            <= 1
}

fn validate_upload_headers(request: &Request, max_bytes: u64) -> ApiResult<Option<u64>> {
    let headers = request.headers();
    if headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || !headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(OCTETS.as_bytes()))
    {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_byte_media",
            "Byte uploads require application/octet-stream.",
        ));
    }
    if headers.contains_key(header::CONTENT_ENCODING) || headers.contains_key(header::CONTENT_RANGE)
    {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_byte_encoding",
            "Encoded and partial byte uploads are not supported.",
        ));
    }
    if headers.get_all(header::CONTENT_LENGTH).iter().count() > 1
        || (headers.contains_key(header::CONTENT_LENGTH)
            && headers.contains_key(header::TRANSFER_ENCODING))
    {
        return Err(invalid_body());
    }
    let length = headers
        .get(header::CONTENT_LENGTH)
        .map(|value| {
            let value = value.to_str().map_err(|_| invalid_body())?;
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid_body());
            }
            value.parse::<u64>().map_err(|_| invalid_body())
        })
        .transpose()?;
    if length.is_some_and(|length| length > max_bytes)
        || request.body().size_hint().lower() > max_bytes
    {
        return Err(ApiError::payload_too_large());
    }
    Ok(length)
}

impl<S, const MAX_BYTES: u64> FromRequest<S> for ByteUpload<MAX_BYTES>
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(mut request: Request, _state: &S) -> ApiResult<Self> {
        // Only the managed request coordinator installs this authoritative
        // context. Do not start a new lifetime for a native body.
        let operation = crate::FromScope::<OperationContext>::from_extensions(request.extensions())
            .ok_or_else(ApiError::internal)?;
        let expiry = request
            .extensions()
            .get::<PrincipalContext>()
            .and_then(PrincipalContext::expires_at);
        operation.check()?;
        check_expiry(expiry)?;

        let Some(UploadBinding {
            mut limits,
            borrowed: None,
        }) = crate::request::take_upload(&mut request)
        else {
            return Err(contract_error());
        };
        limits.max_bytes = limits.max_bytes.min(MAX_BYTES);
        let length = validate_upload_headers(&request, limits.max_bytes)?;
        Ok(Self {
            operation,
            frames: UploadFrames {
                body: request.into_body(),
                expiry,
                length,
                received: 0,
                finished: false,
                limits,
            },
            failed: false,
        })
    }
}

impl<const MAX_BYTES: u64> ByteUpload<MAX_BYTES> {
    pub fn declared_length(&self) -> Option<u64> {
        self.frames.length
    }

    /// Logical octets delivered to the application, not resident memory.
    pub fn bytes_received(&self) -> u64 {
        self.frames.received
    }

    /// Read at most one native data frame. Errors are terminal; a failed upload
    /// cannot subsequently report successful EOF.
    pub async fn next_chunk(&mut self) -> ApiResult<Option<Bytes>> {
        if self.failed {
            return Err(invalid_body());
        }
        if self.frames.finished {
            return Ok(None);
        }
        let result = self
            .operation
            .run(self.frames.read_next(&self.operation))
            .await
            .map_err(ApiError::from)
            .flatten();
        if result.is_err() {
            self.failed = true;
            self.frames.body = Body::empty();
        }
        result
    }
}

impl UploadFrames {
    async fn read_next(&mut self, operation: &OperationContext) -> ApiResult<Option<Bytes>> {
        loop {
            operation.check()?;
            let frame = read_frame(&mut self.body, self.expiry).await?;
            operation.check()?;
            check_expiry(self.expiry)?;
            match frame {
                Some(frame) => {
                    // Native trailers are not part of an opaque byte payload.
                    let Ok(data) = frame.into_data() else {
                        continue;
                    };
                    let total = self
                        .received
                        .checked_add(data.len() as u64)
                        .ok_or_else(ApiError::payload_too_large)?;
                    if total > self.limits.max_bytes || data.len() > self.limits.max_chunk_bytes {
                        return Err(ApiError::payload_too_large());
                    }
                    if self.length.is_some_and(|length| {
                        total > length || (total != length && self.body.is_end_stream())
                    }) {
                        return Err(invalid_body());
                    }
                    self.received = total;
                    return Ok(Some(data));
                }
                None => {
                    if self.length.is_some_and(|length| length != self.received) {
                        return Err(invalid_body());
                    }
                    self.finished = true;
                    self.body = Body::empty();
                    return Ok(None);
                }
            }
        }
    }
}

async fn read_frame(
    body: &mut Body,
    expiry: Option<SystemTime>,
) -> ApiResult<Option<Frame<Bytes>>> {
    check_expiry(expiry)?;
    let frame = if let Some(expiry) = expiry {
        let remaining = expiry.duration_since(SystemTime::now()).unwrap_or_default();
        tokio::select! {
            biased;
            _ = tokio::time::sleep(remaining) => return Err(expired()),
            frame = poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)) => frame,
        }
    } else {
        poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)).await
    };
    frame.transpose().map_err(body_error)
}

/// Opaque binary HTTP response. The existing ManagedBody owns the original
/// deadline, request capacity, disconnect/drop, shutdown and credential expiry.
///
/// Finite existing Bytes use the native exact-length body. An arbitrary
/// producer uses unknown-length framing, even if it advertises a size hint:
/// the runtime must observe its terminal outcome rather than treating an
/// unverified Content-Length as proof of successful completion.
pub struct ByteDownload {
    body: Body,
    max_chunk_bytes: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct ManagedByteResponse {
    max_chunk_bytes: usize,
}

// Keep at most one marker-only extension map per worker. Never cache the
// response, its headers/body, or an extension supplied by the application.
// A cache miss (including thread teardown) follows the ordinary HTTP path.
std::thread_local! {
    static MARKER: std::cell::Cell<Option<axum::http::Extensions>> = const { std::cell::Cell::new(None) };
}

impl ManagedByteResponse {
    fn install(self, response: &mut Response) {
        let extensions = response.extensions_mut();
        if extensions.is_empty() {
            if let Ok(Some(mut spare)) = MARKER.try_with(std::cell::Cell::take) {
                if let Some(marker) = spare.get_mut::<Self>() {
                    *marker = self;
                    *extensions = spare;
                    return;
                }
            }
        }
        extensions.insert(self);
    }

    pub(crate) fn detach(response: &mut Response) -> bool {
        let extensions = response.extensions_mut();
        if extensions.len() == 1
            && extensions.get::<Self>().is_some()
            && MARKER
                .try_with(|slot| slot.set(Some(std::mem::take(extensions))))
                .is_ok()
        {
            return true;
        }
        extensions.remove::<Self>().is_some()
    }
}

impl ByteDownload {
    /// A finite, already-owned buffer; this does not read or collect a file.
    pub fn bytes(bytes: Bytes, max_bytes: u64) -> ApiResult<Self> {
        if bytes.len() as u64 > max_bytes {
            return Err(ApiError::internal());
        }
        let length = bytes.len();
        Ok(Self {
            // A finite native buffer has no late producer outcome to withhold.
            // The route still binds its byte budget before the body is polled.
            body: Body::from(bytes),
            max_chunk_bytes: length.max(1),
        })
    }

    /// Limit each producer data frame and the total logical payload. Native
    /// trailers are unsupported by this opaque producer interface. A limit
    /// breach or producer error after headers terminates the wire body.
    /// This does not guarantee allocator/RSS bounds for a producer or Bytes.
    pub fn stream(body: Body, max_bytes: u64, max_chunk_bytes: usize) -> ApiResult<Self> {
        if max_chunk_bytes == 0 || body.size_hint().lower() > max_bytes {
            return Err(ApiError::internal());
        }
        Ok(Self {
            body: Body::new(BoundedDownload::new(body, max_bytes, max_chunk_bytes, None)),
            max_chunk_bytes,
        })
    }

    /// A declared-length producer. The final chunk is withheld until producer
    /// EOF, so an error or extra byte cannot hide behind Content-Length.
    /// Use `bytes(Bytes::new(), ..)` for a known empty response: a native HTTP
    /// stack need not poll an arbitrary producer with Content-Length: 0.
    pub fn stream_with_length(
        body: Body,
        length: u64,
        max_bytes: u64,
        max_chunk_bytes: usize,
    ) -> ApiResult<Self> {
        if length == 0
            || length > max_bytes
            || max_chunk_bytes == 0
            || body.size_hint().lower() > length
        {
            return Err(ApiError::internal());
        }
        Ok(Self {
            body: Body::new(BoundedDownload::new(
                body,
                max_bytes,
                max_chunk_bytes,
                Some(length),
            )),
            max_chunk_bytes,
        })
    }
}

impl IntoResponse for ByteDownload {
    fn into_response(self) -> Response {
        let mut response = (
            [(header::CONTENT_TYPE, HeaderValue::from_static(OCTETS))],
            self.body,
        )
            .into_response();
        if let Some(length) = response.body().size_hint().exact() {
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, length.into());
        }
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        ManagedByteResponse {
            max_chunk_bytes: self.max_chunk_bytes,
        }
        .install(&mut response);
        response
    }
}

struct BoundedDownload {
    body: Body,
    remaining: u64,
    max_chunk_bytes: usize,
    done: bool,
    expected: Option<u64>,
    produced: u64,
    delivered: u64,
    final_frame: Option<Frame<Bytes>>,
}

impl BoundedDownload {
    fn new(body: Body, remaining: u64, max_chunk_bytes: usize, expected: Option<u64>) -> Self {
        Self {
            body,
            remaining,
            max_chunk_bytes,
            done: expected == Some(0),
            expected,
            produced: 0,
            delivered: 0,
            final_frame: None,
        }
    }

    fn finish(&mut self) {
        self.done = true;
        self.body = Body::empty();
    }

    fn fail(&mut self) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        self.final_frame = None;
        self.finish();
        Poll::Ready(Some(Err(std::io::Error::other("byte download failed"))))
    }
}

impl HttpBody for BoundedDownload {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.done {
            return Poll::Ready(None);
        }
        // Keep the final frame local until we know whether EOF suspends.
        // Synchronous EOF hands it straight to the outer byte owner.
        let mut final_frame = None;
        // Bound consecutive ready empty frames so the authoritative timer can
        // make progress even with a cooperative but unproductive producer.
        const POLL_LIMIT: usize = 16;
        for index in 0..POLL_LIMIT {
            return match Pin::new(&mut self.body).poll_frame(cx) {
                Poll::Pending => break,
                Poll::Ready(None) => {
                    if self.expected.is_some_and(|length| self.produced != length) {
                        return self.fail();
                    }
                    let frame = final_frame.or_else(|| self.final_frame.take());
                    self.delivered = self.produced;
                    self.finish();
                    Poll::Ready(frame.map(Ok))
                }
                Poll::Ready(Some(Err(_))) => self.fail(),
                Poll::Ready(Some(Ok(frame))) => {
                    let Some(data) = frame.data_ref() else {
                        return self.fail();
                    };
                    let length = data.len() as u64;
                    if data.len() > self.max_chunk_bytes
                        || length > self.remaining
                        || self
                            .expected
                            .is_some_and(|expected| self.produced.saturating_add(length) > expected)
                    {
                        return self.fail();
                    }
                    self.remaining -= length;
                    self.produced += length;
                    if self.expected == Some(self.produced) {
                        if length > 0 {
                            final_frame = Some(frame);
                        }
                        if index + 1 == POLL_LIMIT {
                            cx.waker().wake_by_ref();
                        }
                        continue;
                    }
                    self.delivered += length;
                    Poll::Ready(Some(Ok(frame)))
                }
            };
        }
        // A suspended producer must never pin an oversized backing
        // allocation across polls, including on a cooperative yield.
        if let Some(frame) = final_frame {
            self.final_frame = Some(
                frame.map_data(|bytes| Bytes::from(Vec::<u8>::from(bytes).into_boxed_slice())),
            );
        }
        Poll::Pending
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }

    fn size_hint(&self) -> SizeHint {
        if self.done {
            SizeHint::with_exact(0)
        } else if let Some(length) = self.expected {
            SizeHint::with_exact(length - self.delivered)
        } else {
            SizeHint::new()
        }
    }
}

type PermitFuture = Pin<Box<dyn Future<Output = Result<BytePermit, ()>> + Send>>;

/// The native body retains buffers/permits; ManagedBody remains the only
/// request finalizer and owns all deadline, cancellation and shutdown signals.
pub(crate) struct BudgetedBody {
    body: Body,
    budget: Option<BufferBudget>,
    limits: ByteStreamContract,
    received: u64,
    permit: Option<BytePermit>,
    waiting: Option<PermitFuture>,
    done: bool,
    expected_length: Option<u64>,
    allow_trailers: bool,
    authority: Option<BodyAuthority>,
}

// A native request Body can escape its handler. It must still lose authority
// when the original request ends; this future only wakes native body polling,
// and creates no task, worker, independent deadline or request lease.
struct BodyAuthority {
    operation: OperationContext,
    expiry: Option<SystemTime>,
    wake: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}
impl BodyAuthority {
    fn new(operation: OperationContext, expiry: Option<SystemTime>) -> Self {
        Self {
            operation,
            expiry,
            wake: None,
        }
    }
    fn interrupted(&mut self, cx: &mut Context<'_>, register: bool) -> Option<axum::Error> {
        let kind = match self.operation.check() {
            Err(crate::core::OperationError::Cancelled) => Some(std::io::ErrorKind::Interrupted),
            Err(crate::core::OperationError::Deadline) => Some(std::io::ErrorKind::TimedOut),
            Ok(()) if check_expiry(self.expiry).is_err() => {
                Some(std::io::ErrorKind::PermissionDenied)
            }
            Ok(()) if register => {
                // Ready input needs only the checks above. Allocate and keep
                // the original wake sources on the first actual pending poll.
                let operation = &self.operation;
                let expiry = self.expiry;
                let wake = self.wake.get_or_insert_with(|| {
                    let owned = operation.clone();
                    Box::pin(async move {
                        let wait = owned.run(std::future::pending::<()>());
                        if let Some(expiry) = expiry {
                            tokio::select! {
                                _ = wait => {},
                                _ = tokio::time::sleep(expiry.duration_since(SystemTime::now()).unwrap_or_default()) => {},
                            }
                        } else {
                            let _ = wait.await;
                        }
                    })
                });
                wake.as_mut()
                    .poll(cx)
                    .is_ready()
                    .then_some(std::io::ErrorKind::TimedOut)
            }
            Ok(()) => None,
        };
        kind.map(|kind| axum::Error::new(std::io::Error::new(kind, "byte request interrupted")))
    }
}

#[derive(Debug)]
struct ByteBodyLimitError;
impl std::fmt::Display for ByteBodyLimitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("byte body limit exceeded")
    }
}
impl Error for ByteBodyLimitError {}

impl BudgetedBody {
    // Called only for a validated, nonempty response. The outer managed
    // body owns interruption and completion; no second boxed body is needed.
    pub(crate) fn download(
        body: Body,
        limits: ByteStreamContract,
        admission: &ByteAdmission,
    ) -> Self {
        Self {
            body,
            budget: Some(admission.download()),
            limits,
            received: 0,
            permit: None,
            waiting: None,
            done: false,
            expected_length: None,
            allow_trailers: false,
            authority: None,
        }
    }

    fn finish(&mut self) {
        self.done = true;
        self.body = Body::empty();
        self.permit = None;
        self.waiting = None;
        self.budget = None;
    }
    fn fail(&mut self) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        self.finish();
        Poll::Ready(Some(Err(axum::Error::new(std::io::Error::other(
            "byte buffer or body limit failed",
        )))))
    }
    fn limit(&mut self) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        self.finish();
        Poll::Ready(Some(Err(axum::Error::new(ByteBodyLimitError))))
    }
    fn pending(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        if let Some(error) = self
            .authority
            .as_mut()
            .and_then(|authority| authority.interrupted(cx, true))
        {
            self.finish();
            Poll::Ready(Some(Err(error)))
        } else {
            Poll::Pending
        }
    }
}

impl HttpBody for BudgetedBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.done {
            return Poll::Ready(None);
        }
        if let Some(error) = self
            .authority
            .as_mut()
            .and_then(|authority| authority.interrupted(cx, false))
        {
            self.finish();
            return Poll::Ready(Some(Err(error)));
        }
        if self.permit.is_none() {
            if self.waiting.is_none() {
                self.permit = self
                    .budget
                    .as_ref()
                    .expect("unfinished body budget")
                    .try_reserve(self.limits.max_chunk_bytes);
                if self.permit.is_none() {
                    self.waiting = Some(Box::pin(
                        self.budget
                            .as_ref()
                            .expect("unfinished body budget")
                            .clone()
                            .reserve(self.limits.max_chunk_bytes),
                    ));
                }
            }
            if let Some(waiting) = &mut self.waiting {
                match waiting.as_mut().poll(cx) {
                    Poll::Pending => return self.pending(cx),
                    Poll::Ready(Err(())) => return self.fail(),
                    Poll::Ready(Ok(permit)) => {
                        self.permit = Some(permit);
                        self.waiting = None;
                    }
                }
            }
        }
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        if frame.is_ready() {
            if let Some(error) = self
                .authority
                .as_mut()
                .and_then(|authority| authority.interrupted(cx, false))
            {
                self.finish();
                return Poll::Ready(Some(Err(error)));
            }
        }
        match frame {
            Poll::Pending => self.pending(cx),
            Poll::Ready(None) => {
                if self
                    .expected_length
                    .is_some_and(|expected| self.received != expected)
                {
                    return self.fail();
                }
                self.finish();
                Poll::Ready(None)
            }
            Poll::Ready(Some(Err(error))) => {
                self.finish();
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(Some(Ok(frame))) => {
                let bytes = match frame.into_data() {
                    Ok(bytes) => bytes,
                    Err(frame) if self.allow_trailers => {
                        self.permit = None;
                        if self.body.is_end_stream() {
                            if self
                                .expected_length
                                .is_some_and(|expected| self.received != expected)
                            {
                                return self.fail();
                            }
                            self.finish();
                        }
                        return Poll::Ready(Some(Ok(frame)));
                    }
                    Err(_) => return self.fail(),
                };
                if bytes.len() > self.limits.max_chunk_bytes
                    || bytes.len() as u64 > self.limits.max_bytes - self.received
                {
                    return self.limit();
                }
                self.received += bytes.len() as u64;
                if self.expected_length.is_some_and(|expected| {
                    self.received > expected
                        || (self.body.is_end_stream() && self.received != expected)
                }) {
                    return self.fail();
                }
                let bytes = self
                    .permit
                    .take()
                    .expect("reserved before polling")
                    .compact(bytes);
                if let Some(error) = self
                    .authority
                    .as_mut()
                    .and_then(|authority| authority.interrupted(cx, false))
                {
                    self.finish();
                    return Poll::Ready(Some(Err(error)));
                }
                if self.body.is_end_stream() {
                    self.finish();
                }
                Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
        }
    }
    fn is_end_stream(&self) -> bool {
        self.done
    }
    fn size_hint(&self) -> SizeHint {
        if self.done {
            SizeHint::with_exact(0)
        } else {
            self.body.size_hint()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn declared_download_compacts_only_when_eof_is_deferred() {
        use futures_util::{stream, StreamExt};
        use http_body_util::BodyExt;
        let source = Bytes::from(vec![7; 65536]);
        let first = || stream::iter([Ok::<_, std::io::Error>(source.slice(..4))]);
        let mut immediate = BoundedDownload::new(Body::from_stream(first()), 4, 4, Some(4));
        let frame = immediate
            .frame()
            .await
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        assert_eq!(frame.as_ptr(), source.as_ptr());
        assert!(immediate.is_end_stream());

        for empty in [0, 15] {
            let frames = first()
                .chain(stream::iter((0..empty).map(|_| Ok(Bytes::new()))))
                .chain(stream::pending());
            let mut held = BoundedDownload::new(Body::from_stream(frames), 4, 4, Some(4));
            assert!(futures_util::poll!(held.frame()).is_pending());
            let data = held.final_frame.as_ref().unwrap().data_ref().unwrap();
            assert_ne!(data.as_ptr(), source.as_ptr());
            assert_eq!(data.as_ref(), &[7; 4]);
            assert!(!held.is_end_stream());
        }
    }

    #[test]
    fn marker_reuse_refreshes_limits_and_leaves_foreign_extensions_alone() {
        let response = |n| {
            ByteDownload::bytes(Bytes::from(vec![1; n]), 64)
                .unwrap()
                .into_response()
        };
        let mut first = response(1);
        let mut overlapping = response(3);
        assert!(ManagedByteResponse::detach(&mut first));
        assert!(!ManagedByteResponse::detach(&mut first));
        let mut next = response(7);
        assert_eq!(
            next.extensions()
                .get::<ManagedByteResponse>()
                .unwrap()
                .max_chunk_bytes,
            7
        );
        assert_eq!(
            overlapping
                .extensions()
                .get::<ManagedByteResponse>()
                .unwrap()
                .max_chunk_bytes,
            3
        );
        overlapping.extensions_mut().insert(String::from("keep"));
        assert!(ManagedByteResponse::detach(&mut overlapping));
        assert_eq!(overlapping.extensions().get::<String>().unwrap(), "keep");
        assert!(ManagedByteResponse::detach(&mut next));
        assert!(response(2).extensions().get::<String>().is_none());
    }
}
