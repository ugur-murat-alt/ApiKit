//! First E2 HTTP increment: opaque octets over the existing request owner.
//!
//! Network/body frames are not application records. No queue, detached worker,
//! storage-specific error, compression, encryption or whole-body collection.
use crate::{core::OperationContext, ApiError, ApiResult, PrincipalContext};
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{FromRequest, Request},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use http_body::{Frame, SizeHint};
use std::{
    error::Error,
    future::poll_fn,
    pin::Pin,
    task::{Context, Poll},
    time::SystemTime,
};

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
/// never an application record. Returned Bytes belong to the application and
/// may retain a larger backing allocation than their logical length.
pub struct ByteUpload<const MAX_BYTES: u64> {
    body: Body,
    operation: OperationContext,
    expiry: Option<SystemTime>,
    length: Option<u64>,
    received: u64,
    finished: bool,
    failed: bool,
}

impl<S, const MAX_BYTES: u64> FromRequest<S> for ByteUpload<MAX_BYTES>
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, _state: &S) -> ApiResult<Self> {
        // Only the managed request coordinator installs this authoritative
        // context. Do not start a new lifetime for a native body.
        let operation = request
            .extensions()
            .get::<OperationContext>()
            .cloned()
            .ok_or_else(ApiError::internal)?;
        let expiry = request
            .extensions()
            .get::<PrincipalContext>()
            .and_then(PrincipalContext::expires_at);
        operation.check()?;
        check_expiry(expiry)?;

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
        if headers.contains_key(header::CONTENT_ENCODING) {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_byte_encoding",
                "Encoded byte uploads are not supported.",
            ));
        }
        if headers.get_all(header::CONTENT_LENGTH).iter().count() > 1 {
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
        if length.is_some_and(|length| length > MAX_BYTES)
            || request.body().size_hint().lower() > MAX_BYTES
        {
            return Err(ApiError::payload_too_large());
        }
        Ok(Self {
            body: request.into_body(),
            operation,
            expiry,
            length,
            received: 0,
            finished: false,
            failed: false,
        })
    }
}

impl<const MAX_BYTES: u64> ByteUpload<MAX_BYTES> {
    pub fn declared_length(&self) -> Option<u64> {
        self.length
    }

    /// Logical octets delivered to the application, not resident memory.
    pub fn bytes_received(&self) -> u64 {
        self.received
    }

    /// Read at most one native data frame. Errors are terminal; a failed upload
    /// cannot subsequently report successful EOF.
    pub async fn next_chunk(&mut self) -> ApiResult<Option<Bytes>> {
        if self.failed {
            return Err(invalid_body());
        }
        if self.finished {
            return Ok(None);
        }
        let result = self.read_next().await;
        if result.is_err() {
            self.failed = true;
            self.body = Body::empty();
        }
        result
    }

    async fn read_next(&mut self) -> ApiResult<Option<Bytes>> {
        loop {
            let frame = self
                .operation
                .run(read_frame(&mut self.body, self.expiry))
                .await??;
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
                    if total > MAX_BYTES {
                        return Err(ApiError::payload_too_large());
                    }
                    if self.length.is_some_and(|length| total > length) {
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
}

#[derive(Clone, Copy)]
pub(crate) struct ManagedByteResponse;

impl ByteDownload {
    /// A finite, already-owned buffer; this does not read or collect a file.
    pub fn bytes(bytes: Bytes, max_bytes: u64) -> ApiResult<Self> {
        if bytes.len() as u64 > max_bytes {
            return Err(ApiError::internal());
        }
        Ok(Self {
            body: Body::from(bytes),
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
            body: Body::new(BoundedDownload {
                body,
                remaining: max_bytes,
                max_chunk_bytes,
                done: false,
            }),
        })
    }
}

impl IntoResponse for ByteDownload {
    fn into_response(self) -> Response {
        let mut response = ([(header::CONTENT_TYPE, OCTETS)], self.body).into_response();
        response.extensions_mut().insert(ManagedByteResponse);
        response
    }
}

struct BoundedDownload {
    body: Body,
    remaining: u64,
    max_chunk_bytes: usize,
    done: bool,
}

impl BoundedDownload {
    fn finish(&mut self) {
        self.done = true;
        self.body = Body::empty();
    }

    fn fail(&mut self) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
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
        match Pin::new(&mut self.body).poll_frame(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => {
                self.finish();
                Poll::Ready(None)
            }
            Poll::Ready(Some(Err(_))) => self.fail(),
            Poll::Ready(Some(Ok(frame))) => {
                let Some(data) = frame.data_ref() else {
                    return self.fail();
                };
                let length = data.len() as u64;
                if data.len() > self.max_chunk_bytes || length > self.remaining {
                    return self.fail();
                }
                self.remaining -= length;
                if self.body.is_end_stream() {
                    self.finish();
                }
                Poll::Ready(Some(Ok(frame)))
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
            SizeHint::new()
        }
    }
}
