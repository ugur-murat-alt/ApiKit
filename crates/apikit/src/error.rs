use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    error::Error as StdError,
    fmt,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::Duration,
};

pub type ApiResult<T> = Result<T, ApiError>;

/// Public problem detail. Never include raw provider/SQL errors or secrets.
///
/// The managed runtime adds an opaque occurrence URI and request ID without
/// reading the serialized response body. Outside that runtime this still emits
/// a standalone RFC 9457 problem document.
///
/// An error has two faces. Status, code, detail and [`ApiError::with_data`] are
/// public. The cause given to [`ApiError::unexpected`] or
/// [`ApiError::with_source`] is private: no transport serializes it, `Debug`
/// omits its text, and only application code reading [`ApiError::source`] (for
/// example an operation observer) can record it.
pub struct ApiError {
    status: StatusCode,
    code: Cow<'static, str>,
    detail: Cow<'static, str>,
    interruption: Option<Interruption>,
    // Most errors carry neither; keep the ordinary value small.
    extra: Option<Box<ErrorExtra>>,
}

/// The framework itself ended or refused the work. Only framework code sets
/// this; an application error whose code merely reads like one stays its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Interruption {
    Cancelled,
    Deadline,
    Capacity,
}

#[derive(Default)]
struct ErrorExtra {
    data: Option<Value>,
    source: Option<Box<dyn StdError + Send + Sync>>,
    retry_after: Option<Duration>,
    /// An authenticator turned the caller away for this. Never guessed from the
    /// status or code of an application's error.
    refusal: Option<crate::auth::AuthenticationRefusal>,
}

impl fmt::Debug for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiError")
            .field("status", &self.status)
            .field("code", &self.code)
            .field("detail", &self.detail)
            .field("has_data", &self.data().is_some())
            .field("has_source", &self.source().is_some())
            .finish()
    }
}

#[derive(Serialize)]
struct Problem<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    title: &'static str,
    status: u16,
    code: &'a str,
    detail: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<&'a str>,
}

// Private metadata distinguishes controlled errors from arbitrary bodies. In
// particular, a rejection body is never parsed, buffered or copied into detail.
#[derive(Clone, Debug)]
struct ManagedProblem {
    code: Cow<'static, str>,
    detail: Cow<'static, str>,
    data: Option<Box<Value>>,
}

/// Built-in responses with an existing public error representation (readiness), and
/// [`OwnError`]. This is a trusted in-process marker, never selected by an HTTP header.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreserveErrorResponse;

/// An error answer of the application whose form somebody else decided, such as the
/// `{"error": "invalid_grant"}` of OAuth. Body, content type and headers go out as they
/// are. Any other answer of a handler with a status of 4xx or 5xx gets the body of an
/// [`ApiError`] instead, because it may come from a library and say too much.
///
/// ```
/// # use apikit_rs::{prelude::*, OwnError};
/// async fn token() -> Result<Json<&'static str>, OwnError<impl axum::response::IntoResponse>> {
///     let refused = serde_json::json!({"error": "invalid_grant"});
///     Err(OwnError((StatusCode::BAD_REQUEST, Json(refused))))
/// }
/// # use apikit_rs::axum;
/// ```
///
/// It says nothing about errors that the handler did not make: see [`ErrorFormat`].
/// Around an [`ApiError`] it changes nothing. The application answers for what is in it.
#[derive(Clone, Copy, Debug)]
pub struct OwnError<R>(pub R);

impl<R: IntoResponse> IntoResponse for OwnError<R> {
    fn into_response(self) -> Response {
        let mut response = self.0.into_response();
        response.extensions_mut().insert(PreserveErrorResponse);
        response
    }
}

/// The form of the errors that are not the handler's own answer: each [`ApiError`],
/// input an extractor refused, and what the package refuses itself, such as a missing
/// credential, a body that is too large, no free place or a deadline.
///
/// Give it to one route with [`Contract::errors`](crate::Contract::errors) or to the
/// whole application with [`Api::errors`](crate::Api::errors). Without one they are
/// problem documents (RFC 9457).
///
/// ```
/// # use apikit_rs::ErrorFormat;
/// # use serde_json::json;
/// let schema = json!({"type": "object", "required": ["error"],
///     "properties": {"error": {"type": "string"}}});
/// let format = ErrorFormat::new("application/json", schema, |error, _request_id| {
///     json!({"error": error.code()}).to_string()
/// })
/// .status(422, 400);
/// ```
#[derive(Clone)]
pub struct ErrorFormat {
    format: Arc<Format>,
    statuses: BTreeMap<u16, u16>,
}

type FormatBody = dyn Fn(&ApiError, &str) -> Bytes + Send + Sync;

struct Format {
    content_type: String,
    schema: Arc<Value>,
    body: Box<FormatBody>,
}

impl ErrorFormat {
    /// `body` gets what a client may see of the error and the request ID, and gives
    /// the bytes to send. A private cause ([`ApiError::source`]) is not there any
    /// more, but `detail` and `data` may repeat input: escape them where the format
    /// needs it. If `body` panics the client gets the problem document.
    ///
    /// `content_type` is sent with it. Together with the JSON Schema it describes the
    /// body in OpenAPI; a body that is no JSON is a string there. Headers such as
    /// `Retry-After`, `Allow` and `WWW-Authenticate` are the same as without a format.
    pub fn new<B: Into<Bytes>>(
        content_type: impl Into<String>,
        schema: Value,
        body: impl Fn(&ApiError, &str) -> B + Send + Sync + 'static,
    ) -> Self {
        Self {
            format: Arc::new(Format {
                content_type: content_type.into(),
                schema: Arc::new(schema),
                body: Box::new(move |error, id| body(error, id).into()),
            }),
            statuses: BTreeMap::new(),
        }
    }

    /// Send `sent` instead of `status`; both are 4xx or 5xx. Uploads and routes that
    /// answer with files keep theirs, because their clients act on them.
    pub fn status(mut self, status: u16, sent: u16) -> Self {
        self.statuses.insert(status, sent);
        self
    }

    pub(crate) fn keep_statuses(mut self) -> Self {
        self.statuses.clear();
        self
    }

    pub(crate) fn content_type(&self) -> &str {
        &self.format.content_type
    }

    pub(crate) fn schema(&self) -> &Arc<Value> {
        &self.format.schema
    }

    pub(crate) fn sent(&self, status: u16) -> u16 {
        self.statuses.get(&status).copied().unwrap_or(status)
    }

    pub(crate) fn valid_statuses(&self) -> bool {
        let mut all = self.statuses.iter().flat_map(|(from, to)| [from, to]);
        all.all(|status| (400..600).contains(status))
    }

    /// The last step of an answer: nothing after it knows the error any more.
    pub(crate) fn apply(&self, response: Response, request_id: &str) -> Response {
        let Some(problem) = response.extensions().get::<ManagedProblem>() else {
            return response;
        };
        let mut error = ApiError::new(
            response.status(),
            problem.code.clone(),
            problem.detail.clone(),
        );
        if let Some(data) = &problem.data {
            error = error.with_data((**data).clone());
        }
        let wait = response.headers().get(header::RETRY_AFTER);
        if let Some(seconds) = wait.and_then(|wait| wait.to_str().ok()?.parse().ok()) {
            error = error.with_retry_after(Duration::from_secs(seconds));
        }
        let body = catch_unwind(AssertUnwindSafe(|| (self.format.body)(&error, request_id)));
        let (Ok(body), Ok(content_type), Ok(status)) = (
            body,
            header::HeaderValue::from_str(self.content_type()),
            StatusCode::from_u16(self.sent(response.status().as_u16())),
        ) else {
            tracing::error!("error_format_failed");
            return response;
        };
        let (mut parts, _) = response.into_parts();
        parts.status = status;
        parts.extensions.remove::<ManagedProblem>();
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.insert(header::CONTENT_TYPE, content_type);
        Response::from_parts(parts, Body::from(body))
    }
}

impl fmt::Debug for ErrorFormat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ErrorFormat")
            .field("content_type", &self.format.content_type)
            .field("schema", &self.format.schema)
            .field("statuses", &self.statuses)
            .finish_non_exhaustive()
    }
}

impl Serialize for ErrorFormat {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut format = serializer.serialize_struct("ErrorFormat", 3)?;
        format.serialize_field("content_type", &self.format.content_type)?;
        format.serialize_field("schema", &self.format.schema)?;
        format.serialize_field("statuses", &self.statuses)?;
        format.end()
    }
}

/// The body is one the package made from an error, not one of a handler.
#[cfg(feature = "schema-validation")]
pub(crate) fn is_managed(response: &Response) -> bool {
    response.extensions().get::<ManagedProblem>().is_some()
}

impl ApiError {
    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    /// Public text, sent to the client.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Public structured data, sent to the client as `data`.
    pub fn data(&self) -> Option<&Value> {
        self.extra.as_ref()?.data.as_ref()
    }

    /// Private cause. Never serialized by any transport.
    pub fn source(&self) -> Option<&(dyn StdError + Send + Sync + 'static)> {
        self.extra.as_ref()?.source.as_deref()
    }

    /// A failure the client did not cause and should not see: the client gets
    /// the ordinary internal error, the application keeps `source`.
    ///
    /// `load().await.map_err(ApiError::unexpected)?`
    pub fn unexpected(source: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        Self::internal().with_source(source)
    }

    /// Attach public structured data. Keep it small and free of secrets.
    pub fn with_data(mut self, data: Value) -> Self {
        self.extra.get_or_insert_default().data = Some(data);
        self
    }

    /// Tell the client how long to wait before it tries again. Over HTTP this is
    /// the header `Retry-After`, in the built-in message format of an operation
    /// socket the member `retry_after`, both in whole seconds, rounded up.
    pub fn with_retry_after(mut self, wait: Duration) -> Self {
        self.extra.get_or_insert_default().retry_after = Some(wait);
        self
    }

    pub fn retry_after(&self) -> Option<Duration> {
        self.extra.as_ref()?.retry_after
    }

    /// [`Self::retry_after`] as clients get it, at least 1.
    pub fn retry_after_seconds(&self) -> Option<u64> {
        let wait = self.retry_after()?;
        let seconds = wait.as_secs();
        Some(
            seconds
                .saturating_add(u64::from(wait.subsec_nanos() > 0))
                .max(1),
        )
    }

    pub(crate) fn refused(mut self, refusal: crate::auth::AuthenticationRefusal) -> Self {
        self.extra.get_or_insert_default().refusal = Some(refusal);
        self
    }

    pub(crate) fn refusal(&self) -> Option<crate::auth::AuthenticationRefusal> {
        self.extra.as_ref()?.refusal
    }

    /// Attach the private cause of this error.
    pub fn with_source(mut self, source: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        self.extra.get_or_insert_default().source = Some(source.into());
        self
    }

    pub fn new(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        detail: impl Into<Cow<'static, str>>,
    ) -> Self {
        let status = if status.is_client_error() || status.is_server_error() {
            status
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        Self {
            status,
            code: code.into(),
            detail: detail.into(),
            interruption: None,
            extra: None,
        }
    }

    pub(crate) fn interrupted(mut self, interruption: Interruption) -> Self {
        self.interruption = Some(interruption);
        self
    }

    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub(crate) fn interruption(&self) -> Option<Interruption> {
        self.interruption
    }

    pub fn invalid(detail: impl Into<Cow<'static, str>>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            detail,
        )
    }
    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "An internal error occurred.",
        )
    }
    pub(crate) fn payload_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Request body exceeds the configured limit.",
        )
    }
}

/// Use the same safe categories as the managed request lifecycle when an
/// application awaits work under its installed operation context. The existing
/// deadline and cancellation signal stay authoritative; this conversion does
/// not retry work or imply that a cancelled mutation was rolled back.
impl From<crate::core::OperationError> for ApiError {
    fn from(error: crate::core::OperationError) -> Self {
        let (code, detail, interruption) = match error {
            crate::core::OperationError::Cancelled => (
                "request_cancelled",
                "Request was cancelled.",
                Interruption::Cancelled,
            ),
            crate::core::OperationError::Deadline => (
                "request_deadline_exceeded",
                "Request deadline exceeded.",
                Interruption::Deadline,
            ),
        };
        Self::new(StatusCode::SERVICE_UNAVAILABLE, code, detail).interrupted(interruption)
    }
}

impl ManagedProblem {
    fn response(&self, status: StatusCode, request_id: Option<&str>) -> Response {
        let problem = Problem {
            kind: "about:blank",
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            code: &self.code,
            detail: &self.detail,
            data: self.data.as_deref(),
            // The request ID is generated by the runtime; this URI never embeds
            // the request path, query string or any client-supplied identifier.
            instance: request_id.map(|id| format!("urn:uuid:{id}")),
            request_id,
        };
        let mut response = (status, Json(problem)).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/problem+json"),
        );
        response
    }

    fn generic(status: StatusCode) -> Self {
        let (code, detail) = match status {
            StatusCode::BAD_REQUEST => ("bad_request", "Request could not be accepted."),
            StatusCode::UNAUTHORIZED => ("unauthorized", "Authentication is required."),
            StatusCode::FORBIDDEN => ("forbidden", "Access is denied."),
            StatusCode::NOT_FOUND => ("not_found", "No matching route."),
            StatusCode::METHOD_NOT_ALLOWED => (
                "method_not_allowed",
                "The request method is not supported for this route.",
            ),
            StatusCode::REQUEST_TIMEOUT => ("request_timeout", "Request timed out."),
            StatusCode::PAYLOAD_TOO_LARGE => (
                "payload_too_large",
                "Request body exceeds the configured limit.",
            ),
            StatusCode::UNSUPPORTED_MEDIA_TYPE => (
                "unsupported_media_type",
                "Request content type is not supported.",
            ),
            StatusCode::UNPROCESSABLE_ENTITY => (
                "unprocessable_entity",
                "Request content could not be accepted.",
            ),
            StatusCode::TOO_MANY_REQUESTS => ("too_many_requests", "Too many requests."),
            StatusCode::INTERNAL_SERVER_ERROR => ("internal_error", "An internal error occurred."),
            StatusCode::BAD_GATEWAY => ("bad_gateway", "An upstream service failed."),
            StatusCode::SERVICE_UNAVAILABLE => ("service_unavailable", "Service is unavailable."),
            StatusCode::GATEWAY_TIMEOUT => ("gateway_timeout", "An upstream service timed out."),
            _ => ("http_error", "The request could not be completed."),
        };
        Self {
            code: code.into(),
            detail: detail.into(),
            data: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let wait = self.retry_after_seconds();
        let metadata = ManagedProblem {
            code: self.code,
            detail: self.detail,
            data: self.extra.and_then(|extra| extra.data).map(Box::new),
        };
        let mut response = metadata.response(self.status, None);
        response.extensions_mut().insert(metadata);
        if let Some(seconds) = wait {
            let headers = response.headers_mut();
            headers.insert(header::RETRY_AFTER, seconds.into());
            headers.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
        }
        response
    }
}

/// Translate only controlled categories; never copy arbitrary HTTP error bodies
/// or backend messages into native gRPC status metadata.
#[cfg(feature = "grpc")]
pub(crate) fn grpc_response(response: Response) -> Response {
    use tonic::{Code, Status};
    if response.status().is_success() {
        return response;
    }
    let managed = response
        .extensions()
        .get::<ManagedProblem>()
        .map(|p| p.code.as_ref());
    let code = match managed {
        Some("request_cancelled") => Code::Cancelled,
        Some(code) if code.ends_with("deadline_exceeded") => Code::DeadlineExceeded,
        Some(code) if code.ends_with("capacity_exceeded") => Code::ResourceExhausted,
        _ => match response.status() {
            StatusCode::UNAUTHORIZED => Code::Unauthenticated,
            StatusCode::FORBIDDEN => Code::PermissionDenied,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => Code::Unimplemented,
            StatusCode::BAD_REQUEST
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::UNSUPPORTED_MEDIA_TYPE => Code::InvalidArgument,
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => Code::DeadlineExceeded,
            StatusCode::PAYLOAD_TOO_LARGE | StatusCode::TOO_MANY_REQUESTS => {
                Code::ResourceExhausted
            }
            StatusCode::SERVICE_UNAVAILABLE | StatusCode::BAD_GATEWAY => Code::Unavailable,
            _ => Code::Internal,
        },
    };
    crate::grpc::status_response(Status::new(
        code,
        match code {
            Code::Cancelled => "RPC cancelled",
            Code::DeadlineExceeded => "RPC deadline exceeded",
            Code::ResourceExhausted => "RPC capacity or message limit exceeded",
            Code::Unauthenticated => "valid credentials required",
            Code::PermissionDenied => "access denied",
            Code::Unimplemented => "RPC not implemented",
            Code::InvalidArgument => "invalid RPC request",
            Code::Unavailable => "service unavailable",
            _ => "internal RPC error",
        },
    ))
}

fn is_problem_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| {
            media_type
                .trim()
                .eq_ignore_ascii_case("application/problem+json")
        })
}

/// Normalize errors after all managed stages, including Axum/Tower rejections.
///
/// Explicit application/problem+json responses and [`OwnError`] remain app-owned and
/// are not parsed or modified. Other unmanaged error bodies are replaced with safe
/// status-based details. Request correlation for preserved bodies is carried
/// only in the x-request-id header, which the lifecycle manager sets.
pub(crate) fn normalize_response(mut response: Response, request_id: &str) -> Response {
    let mut status = response.status();
    let mut metadata = response.extensions_mut().remove::<ManagedProblem>();
    if !status.is_client_error() && !status.is_server_error() {
        if metadata.is_none() {
            return response;
        }
        // An outer status tuple must not disguise a managed failure as success
        // or a redirect. Treat that invalid response as an internal error rather
        // than preserving its mismatched code or potentially sensitive detail.
        status = StatusCode::INTERNAL_SERVER_ERROR;
        *response.status_mut() = status;
        metadata = Some(ManagedProblem::generic(status));
    }
    if metadata.is_none()
        && (response
            .extensions()
            .get::<PreserveErrorResponse>()
            .is_some()
            || is_problem_json(response.headers()))
    {
        return response;
    }
    let metadata = metadata.unwrap_or_else(|| ManagedProblem::generic(status));
    // Use the final HTTP status: tuples or response middleware may have changed
    // it after ApiError::into_response initially built its body.
    let body = metadata.response(status, Some(request_id)).into_body();
    let (mut parts, _) = response.into_parts();
    // Preserve protocol headers such as Allow, WWW-Authenticate and Retry-After,
    // but not metadata describing the body being replaced or its framing.
    for name in [
        "content-length",
        "content-encoding",
        "content-range",
        "content-location",
        "content-language",
        "content-disposition",
        "etag",
        "last-modified",
        "accept-ranges",
        "content-md5",
        "digest",
        "content-digest",
        "repr-digest",
        "trailer",
        "transfer-encoding",
    ] {
        parts.headers.remove(name);
    }
    parts.headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/problem+json"),
    );
    parts.extensions.insert(metadata);
    Response::from_parts(parts, body)
}
