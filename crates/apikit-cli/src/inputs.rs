//! Bounded request inputs and explicit environment-backed credentials.
//!
//! Environment references are resolved immediately before dispatch. They never
//! interpolate files, shell commands, URLs, or other environment variables.

use apikit::{
    axum::{
        body::{Body, Bytes},
        http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request},
    },
    core::OperationContext,
    origin_uri,
    secrets::{resolve_secret, SecretProvider, SecretRef, SecretValue},
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    future::Future,
    io::{Read, Write},
    path::Path,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

pub const MAX_INPUT: usize = 2 * 1024 * 1024;
const MAX_EVENTS: usize = 64;
const MAX_URI: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_HEADER_VALUE: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_REDACTION_SECRETS: usize = 128;
const REDACTED: &str = "[REDACTED]";

/// Bounded fixture octets, emitted as native HTTP body chunks. Chunk boundaries
/// are deliberately not application-record boundaries. Input fixture storage is
/// bounded separately from the runtime's managed stream budgets.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByteBody {
    pub chunks: Vec<Vec<u8>>,
    #[serde(default = "known_length_default")]
    pub known_length: bool,
    /// Pause between chunks within the existing case deadline (milliseconds).
    #[serde(default)]
    pub delay_ms: u64,
}

fn known_length_default() -> bool {
    true
}

impl fmt::Debug for ByteBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ByteBody([REDACTED])")
    }
}

impl ByteBody {
    pub fn new(chunks: Vec<Vec<u8>>) -> Self {
        Self {
            chunks,
            known_length: true,
            delay_ms: 0,
        }
    }

    pub fn unknown_length(mut self) -> Self {
        self.known_length = false;
        self
    }

    pub fn delay_ms(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    fn validate(&self) -> Result<usize, String> {
        if self.chunks.len() > 256 || self.delay_ms > 60_000 {
            return Err("byte body exceeds fixture chunk count or delay limit".into());
        }
        let mut total = 0usize;
        for chunk in &self.chunks {
            if chunk.len() > 64 * 1024 || chunk.len() > MAX_INPUT.saturating_sub(total) {
                return Err("byte body exceeds fixture chunk or total limit".into());
            }
            total += chunk.len();
        }
        Ok(total)
    }
}

#[derive(Clone)]
pub(crate) struct ByteBodyMarker;

struct FixtureByteBody {
    chunks: VecDeque<Bytes>,
    remaining: usize,
    known_length: bool,
    delay: Duration,
    wait: Option<Pin<Box<tokio::time::Sleep>>>,
    yielded: bool,
}

impl hyper::body::Body for FixtureByteBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        if self.chunks.is_empty() {
            return Poll::Ready(None);
        }
        if self.yielded && !self.delay.is_zero() {
            let delay = self.delay;
            let wait = self
                .wait
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(delay)));
            if wait.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.wait = None;
        }
        let chunk = self.chunks.pop_front().expect("nonempty fixture chunks");
        self.remaining -= chunk.len();
        self.yielded = true;
        Poll::Ready(Some(Ok(hyper::body::Frame::data(chunk))))
    }

    fn is_end_stream(&self) -> bool {
        self.chunks.is_empty()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        let mut hint = hyper::body::SizeHint::new();
        if self.known_length {
            hint.set_exact(self.remaining as u64);
        }
        hint
    }
}

/// A non-sensitive literal or an explicitly named environment variable.
/// Authorization, cookie, API-key and token headers require `Env`.
#[derive(Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum HeaderSource {
    Literal(String),
    Env { env: String },
    Secret { secret: SecretRef },
    BearerSecret { bearer_secret: SecretRef },
}

impl fmt::Debug for HeaderSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Literal(_) => "Literal([REDACTED])",
            Self::Env { .. } => "Env([REDACTED])",
            Self::Secret { .. } => "Secret([REDACTED])",
            Self::BearerSecret { .. } => "BearerSecret([REDACTED])",
        })
    }
}

/// An origin-form request to the application's real router. Unsafe methods
/// require two independent opt-ins, including when expecting an error response.
///
/// With the method `CALL` it calls the typed operation named by `path` instead:
/// `body` is its input, `headers` are the credentials of the caller and the
/// status of a success is 200. See [`RequestSpec::operation`].
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestSpec {
    pub method: String,
    pub path: String,
    /// Operations called first on the same connection, such as a greeting.
    /// Each must succeed. Only for `CALL`.
    #[serde(default)]
    pub before: Vec<OperationCall>,
    /// Operations called once the tested one follows its stream, usually to
    /// cause the events. Each must succeed. Only for a live operation, called
    /// with `CALL` or with `GET` on its event stream.
    #[serde(default)]
    pub then: Vec<OperationCall>,
    /// How many events to wait for. They are the member `events` of the reply.
    #[serde(default)]
    pub events: usize,
    #[serde(default, deserialize_with = "present_json")]
    pub body: Option<Value>,
    #[serde(default)]
    pub raw_body: Option<String>,
    #[serde(default)]
    pub byte_body: Option<ByteBody>,
    #[serde(default)]
    pub headers: BTreeMap<String, HeaderSource>,
    #[serde(default)]
    pub bearer_env: Option<String>,
}

/// The method of a request that calls a typed operation by name.
pub const CALL: &str = "CALL";

/// One call of a typed operation.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationCall {
    pub operation: String,
    #[serde(default)]
    pub input: Value,
}

impl OperationCall {
    pub fn new(operation: impl Into<String>, input: Value) -> Self {
        Self {
            operation: operation.into(),
            input,
        }
    }
}

fn present_json<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

impl fmt::Debug for RequestSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Even an invalid method/path can contain user-provided credentials.
        f.write_str("RequestSpec { request: [REDACTED] }")
    }
}

pub struct PreparedRequest {
    pub request: Request<Body>,
    pub redactor: Redactor,
    pub(crate) call: Option<PreparedCall>,
    pub(crate) sends_credential: bool,
    #[cfg_attr(not(feature = "live"), allow(dead_code))]
    pub(crate) then: Vec<OperationCall>,
    pub(crate) events: usize,
}

/// The calls of a `CALL` request; the last one is the one under test. The
/// request beside it carries the credentials.
#[cfg_attr(not(feature = "operations"), allow(dead_code))]
pub(crate) struct PreparedCall {
    pub calls: Vec<OperationCall>,
    /// Whether verified credentials are needed; set from the registration.
    pub protected: bool,
    /// The route that speaks the built-in message format, if there is one.
    pub socket: Option<String>,
    /// Whether the tested operation sends events.
    pub live: bool,
    /// Another call that would send events nobody expects.
    pub stray: Option<String>,
}

impl fmt::Debug for PreparedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PreparedRequest { request: [REDACTED] }")
    }
}

impl RequestSpec {
    pub fn new(method: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            before: Vec::new(),
            then: Vec::new(),
            events: 0,
            body: None,
            raw_body: None,
            byte_body: None,
            headers: BTreeMap::new(),
            bearer_env: None,
        }
    }

    /// Call the typed operation `name` with `input`: in process, or over a real
    /// WebSocket when the run is local. The reply is checked like a response:
    /// 200 with the result as its body, or the status of the error with
    /// `code`, `detail` and `data`.
    pub fn operation(name: impl Into<String>, input: Value) -> Self {
        Self::new(CALL, name).json_body(input)
    }

    /// Call another operation first on the same connection.
    pub fn before(mut self, operation: impl Into<String>, input: Value) -> Self {
        self.before.push(OperationCall::new(operation, input));
        self
    }

    /// Call another operation once the tested live one follows its stream.
    pub fn then(mut self, operation: impl Into<String>, input: Value) -> Self {
        self.then.push(OperationCall::new(operation, input));
        self
    }

    /// Wait for this many events of the tested live operation. Its result then
    /// has their data as `events`, for assertions such as `/events/0/price`.
    pub fn events(mut self, count: usize) -> Self {
        self.events = count;
        self
    }

    /// The names of the headers whose value comes from a secret.
    pub(crate) fn credential_headers(&self) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(_, source)| !matches!(source, HeaderSource::Literal(_)))
            .map(|(name, _)| name.as_str())
            .chain(self.bearer_env.as_ref().map(|_| "authorization"))
            .collect()
    }

    pub(crate) fn is_operation(&self) -> bool {
        self.method == CALL
    }

    /// Set the JSON body, including an explicit JSON null. Validation still
    /// rejects a request that also declares a raw body.
    pub fn json_body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// Set a raw body for a non-JSON request or an intentional negative case.
    /// This does not clear a JSON body or relax the runner's input limits.
    pub fn raw_body(mut self, body: impl Into<String>) -> Self {
        self.raw_body = Some(body.into());
        self
    }

    pub fn byte_body(mut self, body: ByteBody) -> Self {
        self.byte_body = Some(body);
        self
    }

    /// Set a header source. Sensitive headers still require an environment or
    /// SecretProvider reference; this method does not resolve credentials.
    /// Repeating an identical name replaces its earlier source, as with the
    /// public map; differently cased duplicates remain validation errors.
    pub fn header(mut self, name: impl Into<String>, source: HeaderSource) -> Self {
        self.headers.insert(name.into(), source);
        self
    }

    /// Name the environment variable holding a bearer token. Resolution and
    /// redaction stay with the existing runner; no secret is read here.
    pub fn bearer_env(mut self, name: impl Into<String>) -> Self {
        self.bearer_env = Some(name.into());
        self
    }

    pub fn read_only(&self) -> bool {
        self.then.is_empty() && matches!(self.method.as_str(), "GET" | "HEAD" | "OPTIONS")
    }

    /// Validate request structure without reading environment variables or
    /// starting resources. Credential availability and resolved header values
    /// are checked later by `prepare`; static validation does not permit writes.
    pub fn validate(&self) -> Result<(), String> {
        self.prepare_with(true, true, |_| Some("static-validation-placeholder".into()))
            .map(|_| ())
    }

    pub fn prepare(&self, isolated: bool, allow_write: bool) -> Result<PreparedRequest, String> {
        self.prepare_with(isolated, allow_write, |name| std::env::var(name).ok())
    }

    /// Resolve credentials through the existing provider under one caller-owned
    /// deadline. All inputs are structurally checked before provider I/O.
    pub async fn prepare_with_provider(
        &self,
        isolated: bool,
        allow_write: bool,
        provider: &dyn SecretProvider,
        context: &OperationContext,
    ) -> Result<PreparedRequest, String> {
        self.validate()?;
        if !(self.read_only() || isolated && allow_write) {
            return Err("write requests require --allow-write and application-selected isolated test resources".into());
        }
        let mut references = BTreeMap::new();
        for source in self.headers.values() {
            match source {
                HeaderSource::Literal(_) => {}
                HeaderSource::Env { env } => {
                    references.insert(env.clone(), SecretRef::parse(&format!("env:{env}"))
                        .map_err(|_| "invalid provider environment reference; use an uppercase environment name")?);
                }
                HeaderSource::Secret { secret }
                | HeaderSource::BearerSecret {
                    bearer_secret: secret,
                } => {
                    references.insert(reference_key(secret), secret.clone());
                }
            }
        }
        if let Some(env) = &self.bearer_env {
            references.insert(
                env.clone(),
                SecretRef::parse(&format!("env:{env}")).map_err(|_| {
                    "invalid provider environment reference; use an uppercase environment name"
                })?,
            );
        }
        let mut resolved: BTreeMap<String, SecretValue> = BTreeMap::new();
        for (key, reference) in references {
            let value = resolve_secret(provider, &reference, context)
                .await
                .map_err(|_| "credential resolution failed or exceeded deadline")?;
            resolved.insert(key, value);
        }
        self.prepare_with(isolated, allow_write, |name| {
            resolved.get(name).map(|value| value.expose().to_owned())
        })
    }

    fn prepare_with(
        &self,
        isolated: bool,
        allow_write: bool,
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Result<PreparedRequest, String> {
        let operation = self.is_operation();
        if operation {
            let names = self
                .before
                .iter()
                .map(|call| &call.operation)
                .chain([&self.path]);
            check_names(names)?;
            if self.raw_body.is_some() || self.byte_body.is_some() || self.before.len() > 16 {
                return Err("an operation takes a JSON body and at most 16 calls before it".into());
            }
        } else if self.events > 0 && self.method != "GET" {
            return Err("only CALL and GET can wait for events".into());
        } else if !self.before.is_empty() {
            return Err("calls before a request need the method CALL".into());
        } else if !matches!(
            self.method.as_str(),
            "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT" | "PATCH" | "DELETE"
        ) {
            return Err("unsupported request method".into());
        }
        check_names(self.then.iter().map(|call| &call.operation))?;
        if self.then.len() > 16 || self.events > MAX_EVENTS {
            return Err("a case takes at most 16 calls after it and 64 events".into());
        }
        if !self.then.is_empty() && self.events == 0 {
            return Err("calls after a request need the number of events to wait for".into());
        }
        if !(self.read_only() || isolated && allow_write) {
            return Err(
                "write requests require --allow-write and application-selected isolated test resources"
                    .into(),
            );
        }
        let method: Method = if operation {
            // Only its headers are used, for the handshake or verification.
            Method::GET
        } else {
            self.method.parse().map_err(|_| "invalid request method")?
        };
        if self.path.len() > MAX_URI {
            return Err("request path exceeds CLI input limit".into());
        }
        let uri = origin_uri(if operation { "/" } else { &self.path })
            .ok_or("only relative origin-form paths are accepted")?;
        if self.body.is_some() && self.raw_body.is_some() {
            return Err("JSON body and raw body cannot be combined".into());
        }
        if self.byte_body.is_some() && (self.body.is_some() || self.raw_body.is_some()) {
            return Err("byte body cannot be combined with JSON or raw text body".into());
        }
        let byte_length = self
            .byte_body
            .as_ref()
            .map(ByteBody::validate)
            .transpose()?;
        let body = match (&self.body, &self.raw_body) {
            (Some(value), None) => {
                let mut writer = LimitedBody(Vec::new());
                serde_json::to_writer(&mut writer, value)
                    .map_err(|_| "request body exceeds CLI input limit or cannot be encoded")?;
                writer.0
            }
            (None, Some(value)) if value.len() <= MAX_INPUT => value.as_bytes().to_vec(),
            (None, Some(_)) => return Err("request body exceeds CLI input limit".into()),
            _ => Vec::new(),
        };
        if self.headers.len() + usize::from(self.bearer_env.is_some()) > MAX_HEADERS {
            return Err("too many request headers".into());
        }
        let mut headers = HeaderMap::new();
        if !operation && (self.body.is_some() || self.raw_body.is_some()) {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        if self.byte_body.is_some() {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
        }
        if self
            .byte_body
            .as_ref()
            .is_some_and(|bytes| bytes.known_length)
        {
            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from(byte_length.expect("validated byte body")),
            );
        }
        let mut seen = BTreeSet::new();
        let mut total_bytes = headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
            .sum::<usize>();
        let mut redactor = Redactor::default();
        for call in self.before.iter().chain(&self.then) {
            redactor.capture_sensitive_json(&call.input);
        }
        if let Some(value) = &self.body {
            redactor.capture_sensitive_json(value);
        } else if let Some(raw) = &self.raw_body {
            // Preserve the exact wire body, including intentionally malformed
            // negative-test input. Valid raw JSON still carries the same known
            // credential fields as `body`, including values echoed as text.
            if let Ok(value) = serde_json::from_str::<Value>(raw) {
                redactor.capture_sensitive_json(&value);
            }
        }
        for (name, source) in &self.headers {
            let name = checked_header_name(name)?;
            if !seen.insert(name.as_str().to_owned()) {
                return Err("duplicate request header (names are case-insensitive)".into());
            }
            let sensitive = sensitive_name(name.as_str());
            let value = match source {
                HeaderSource::Literal(value) => {
                    if sensitive {
                        return Err(
                            "sensitive request headers require an environment reference".into()
                        );
                    }
                    value.clone()
                }
                HeaderSource::Env { env } => {
                    let value = resolve_env(env, &resolve)?;
                    redactor.capture_header(name.as_str(), &value);
                    value
                }
                HeaderSource::Secret { secret }
                | HeaderSource::BearerSecret {
                    bearer_secret: secret,
                } => {
                    let value = resolve(&reference_key(secret)).ok_or(
                        "secret provider references require asynchronous provider resolution",
                    )?;
                    if value.is_empty() || value.len() > MAX_HEADER_VALUE {
                        return Err("secret value is empty or exceeds the header limit".into());
                    }
                    let value = if matches!(source, HeaderSource::BearerSecret { .. }) {
                        if name != header::AUTHORIZATION
                            || !value.bytes().all(|byte| byte.is_ascii_graphic())
                        {
                            return Err(
                                "bearer secret requires authorization and a single ASCII token"
                                    .into(),
                            );
                        }
                        redactor.add(value.clone());
                        format!("Bearer {value}")
                    } else {
                        value
                    };
                    redactor.capture_header(name.as_str(), &value);
                    value
                }
            };
            let mut value = checked_header_value(&value)?;
            // http's Debug output also honors this, including custom credential headers.
            value.set_sensitive(true);
            total_bytes += name.as_str().len() + value.as_bytes().len();
            if total_bytes > MAX_HEADER_BYTES {
                return Err("request headers exceed CLI input limit".into());
            }
            headers.insert(name, value);
        }
        if let Some(name) = &self.bearer_env {
            if headers.contains_key(header::AUTHORIZATION) {
                return Err(
                    "bearer reference cannot be combined with an authorization header".into(),
                );
            }
            let token = resolve_env(name, &resolve)?;
            if !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err("bearer credential must be a single nonempty ASCII token".into());
            }
            redactor.add(token.clone());
            let mut value = checked_header_value(&format!("Bearer {token}"))?;
            value.set_sensitive(true);
            total_bytes += header::AUTHORIZATION.as_str().len() + value.as_bytes().len();
            if total_bytes > MAX_HEADER_BYTES {
                return Err("request headers exceed CLI input limit".into());
            }
            headers.insert(header::AUTHORIZATION, value);
        }
        if headers.len() > MAX_HEADERS {
            return Err("too many request headers".into());
        }
        let body = if let Some(bytes) = &self.byte_body {
            let remaining = byte_length.expect("validated byte body");
            Body::new(FixtureByteBody {
                chunks: bytes
                    .chunks
                    .iter()
                    .map(|chunk| Bytes::copy_from_slice(chunk))
                    .collect(),
                remaining,
                known_length: bytes.known_length,
                delay: Duration::from_millis(bytes.delay_ms),
                wait: None,
                yielded: false,
            })
        } else {
            Body::from(body)
        };
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .body(body)
            .map_err(|_| "invalid request")?;
        if self.byte_body.is_some() {
            request.extensions_mut().insert(ByteBodyMarker);
        }
        *request.headers_mut() = headers;
        let call = operation.then(|| PreparedCall {
            calls: self
                .before
                .iter()
                .cloned()
                .chain([OperationCall::new(
                    self.path.clone(),
                    self.body.clone().unwrap_or_default(),
                )])
                .collect(),
            protected: true,
            socket: None,
            live: false,
            stray: None,
        });
        Ok(PreparedRequest {
            request,
            redactor,
            call,
            sends_credential: !self.credential_headers().is_empty(),
            then: self.then.clone(),
            events: self.events,
        })
    }
}

fn check_names<'a>(names: impl Iterator<Item = &'a String>) -> Result<(), String> {
    for name in names {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-:/".contains(&byte))
        {
            return Err("invalid operation name".into());
        }
    }
    Ok(())
}

fn reference_key(reference: &SecretRef) -> String {
    format!("{}:{}", reference.provider(), reference.key())
}

/// Add provider-backed header references without echoing values in diagnostics.
pub fn add_secret_headers(
    headers: &mut BTreeMap<String, HeaderSource>,
    references: &[String],
    bearer: Option<&str>,
) -> Result<(), String> {
    for value in references {
        let (name, reference) = value
            .split_once('=')
            .ok_or("secret header must be NAME=PROVIDER:KEY")?;
        let name = checked_header_name(name)?.as_str().to_owned();
        let secret =
            SecretRef::parse(reference).map_err(|_| "invalid secret provider reference")?;
        if headers
            .insert(name, HeaderSource::Secret { secret })
            .is_some()
        {
            return Err("duplicate request header (names are case-insensitive)".into());
        }
    }
    if let Some(reference) = bearer {
        let bearer_secret =
            SecretRef::parse(reference).map_err(|_| "invalid secret provider reference")?;
        if headers
            .insert(
                "authorization".into(),
                HeaderSource::BearerSecret { bearer_secret },
            )
            .is_some()
        {
            return Err("duplicate authorization credential".into());
        }
    }
    Ok(())
}

fn checked_header_name(name: &str) -> Result<HeaderName, String> {
    if name.len() > 256 {
        return Err("request header name exceeds CLI input limit".into());
    }
    let name =
        HeaderName::from_bytes(name.as_bytes()).map_err(|_| "invalid request header name")?;
    // These headers would alter authority or connection framing on loopback and
    // cannot have equivalent semantics in Router::oneshot.
    if matches!(
        name.as_str(),
        "host"
            | "connection"
            | "proxy-connection"
            | "keep-alive"
            | "transfer-encoding"
            | "content-length"
            | "te"
            | "trailer"
            | "upgrade"
            | "expect"
            | "proxy-authorization"
            | "proxy-authenticate"
    ) {
        return Err("authority, proxy and transport-control headers are not supported".into());
    }
    Ok(name)
}

fn checked_header_value(value: &str) -> Result<HeaderValue, String> {
    if value.len() > MAX_HEADER_VALUE {
        return Err("request header exceeds CLI input limit".into());
    }
    HeaderValue::from_str(value).map_err(|_| "invalid request header value".into())
}

fn resolve_env(name: &str, resolve: &impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut bytes = name.bytes();
    let valid = name.len() <= 256
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !valid {
        return Err("invalid secret environment reference".into());
    }
    let value = resolve(name).ok_or("secret environment variable is missing or not Unicode")?;
    if value.is_empty() || value.len() > MAX_HEADER_VALUE {
        return Err("secret environment value is empty or exceeds the header limit".into());
    }
    Ok(value)
}

/// Parse repeatable `NAME=VALUE` and `NAME=ENV_NAME` CLI inputs without resolving
/// references or echoing malformed input in diagnostics.
pub fn parse_headers(
    literals: &[String],
    references: &[String],
) -> Result<BTreeMap<String, HeaderSource>, String> {
    let mut headers = BTreeMap::new();
    for (values, is_reference) in [(literals, false), (references, true)] {
        for value in values {
            let (name, value) = value.split_once('=').ok_or("header must be NAME=VALUE")?;
            let name = checked_header_name(name)?.as_str().to_owned();
            if !is_reference && sensitive_name(&name) {
                return Err(
                    "sensitive request headers require --header-env or --bearer-env".into(),
                );
            }
            let source = if is_reference {
                HeaderSource::Env { env: value.into() }
            } else {
                HeaderSource::Literal(value.into())
            };
            if headers.insert(name, source).is_some() {
                return Err("duplicate request header (names are case-insensitive)".into());
            }
        }
    }
    Ok(headers)
}

/// Read bounded regular files, rejecting known FIFO/device inputs. File paths
/// and OS errors are intentionally absent from diagnostics.
pub fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path).map_err(|_| "cannot inspect CLI input file")?;
    if !metadata.is_file() {
        return Err("CLI input must be a regular file".into());
    }
    if metadata.len() > MAX_INPUT as u64 {
        return Err("CLI input file exceeds input limit".into());
    }
    let file = std::fs::File::open(path).map_err(|_| "cannot open CLI input file")?;
    if !file
        .metadata()
        .map_err(|_| "cannot inspect CLI input file")?
        .is_file()
    {
        return Err("CLI input must be a regular file".into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read CLI input file")?;
    if bytes.len() > MAX_INPUT {
        return Err("CLI input file exceeds input limit".into());
    }
    Ok(bytes)
}

struct LimitedBody(Vec<u8>);

impl Write for LimitedBody {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_INPUT.saturating_sub(self.0.len()) {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Redacts resolved secret values and common credential keys from dynamic output.
/// It cannot identify arbitrary application secrets or transformed credentials;
/// applications must also keep their own logs and responses free of secrets.
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Vec<String>,
    suppress: bool,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Redactor([REDACTED])")
    }
}

impl Redactor {
    fn add(&mut self, secret: String) {
        if self.suppress {
            return;
        }
        if !secret.is_empty() && !self.secrets.contains(&secret) {
            if self.secrets.len() == MAX_REDACTION_SECRETS {
                // Large credential collections do not justify unbounded search
                // work, and silently dropping a secret would leak it.
                self.secrets.clear();
                self.suppress = true;
                return;
            }
            self.secrets.push(secret);
            self.secrets
                .sort_by_key(|value| std::cmp::Reverse(value.len()));
        }
    }

    pub fn merge(&mut self, other: Redactor) {
        if other.suppress {
            self.secrets.clear();
            self.suppress = true;
            return;
        }
        for value in other.secrets {
            self.add(value);
        }
    }

    pub fn redact_str(&self, value: &str) -> String {
        // Native S3 presigned URLs are bearer credentials even when the secret
        // provider never supplied the derived signature to the CLI. Suppress
        // the complete string in both successful bodies and assertion errors.
        if self.suppress || contains_s3_capability(value) {
            return REDACTED.into();
        }
        if self.secrets.is_empty() {
            return value.to_owned();
        }
        // Scan source text once. Replacements never become inputs to subsequent
        // replacements (a one-character secret must not corrupt [REDACTED]).
        let mut output = String::with_capacity(value.len());
        let mut remaining = value;
        while !remaining.is_empty() {
            if let Some(secret) = self
                .secrets
                .iter()
                .find(|secret| remaining.starts_with(secret.as_str()))
            {
                output.push_str(REDACTED);
                remaining = &remaining[secret.len()..];
            } else {
                let next = remaining.chars().next().expect("nonempty string");
                output.push(next);
                remaining = &remaining[next.len_utf8()..];
            }
        }
        output
    }

    pub fn sanitize_json(&self, value: &mut Value) {
        if self.suppress {
            *value = Value::String(REDACTED.into());
            return;
        }
        match value {
            Value::String(text) => *text = self.redact_str(text),
            Value::Array(values) => {
                for value in values {
                    self.sanitize_json(value);
                }
            }
            Value::Object(object) => {
                let mut sanitized = serde_json::Map::new();
                for (key, mut value) in std::mem::take(object) {
                    if sensitive_name(&key) {
                        value = Value::String(REDACTED.into());
                    } else {
                        self.sanitize_json(&mut value);
                    }
                    sanitized.insert(self.redact_str(&key), value);
                }
                *object = sanitized;
            }
            Value::Number(_) | Value::Bool(_) | Value::Null => {
                if self.secrets.contains(&value.to_string()) {
                    *value = Value::String(REDACTED.into());
                }
            }
        }
    }

    fn capture_header(&mut self, name: &str, value: &str) {
        self.add(value.into());
        if name == "authorization" {
            if let Some((_, credentials)) = value.split_once(' ') {
                self.add(credentials.trim().into());
            }
        } else if name == "cookie" {
            for cookie in value.split(';') {
                if let Some((_, value)) = cookie.split_once('=') {
                    self.add(value.trim().into());
                }
            }
        }
    }

    fn capture_sensitive_json(&mut self, value: &Value) {
        match value {
            Value::Object(object) => {
                for (key, value) in object {
                    if sensitive_name(key) {
                        self.capture_strings(value);
                    } else {
                        self.capture_sensitive_json(value);
                    }
                }
            }
            Value::Array(values) => {
                for value in values {
                    self.capture_sensitive_json(value);
                }
            }
            _ => {}
        }
    }

    fn capture_strings(&mut self, value: &Value) {
        match value {
            Value::String(text) => self.add(text.clone()),
            Value::Object(object) => {
                for value in object.values() {
                    self.capture_strings(value);
                }
            }
            Value::Array(values) => {
                for value in values {
                    self.capture_strings(value);
                }
            }
            Value::Number(_) | Value::Bool(_) => self.add(value.to_string()),
            Value::Null => {}
        }
    }
}

fn contains_s3_capability(value: &str) -> bool {
    const MARKER: &[u8] = b"x-amz-signature=";
    let bytes = value.as_bytes();
    bytes
        .windows(MARKER.len())
        .enumerate()
        .any(|(index, window)| {
            index > 0
                && matches!(bytes[index - 1], b'?' | b'&')
                && window.eq_ignore_ascii_case(MARKER)
        })
}

fn sensitive_name(name: &str) -> bool {
    let normalized: String = name
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    matches!(
        normalized.as_str(),
        "authorization"
            | "proxyauthorization"
            | "cookie"
            | "setcookie"
            | "password"
            | "passwd"
            | "credentials"
            | "credential"
            | "privatekey"
            | "accesskey"
            | "session"
            | "sessionid"
    ) || normalized.ends_with("authorization")
        || normalized.ends_with("token")
        || normalized.ends_with("secret")
        || normalized.ends_with("password")
        || normalized.ends_with("apikey")
}

#[cfg(test)]
mod tests {
    use super::*;
    use apikit::axum::body::to_bytes;
    use serde_json::json;

    #[test]
    fn sensitive_headers_require_references_case_insensitively() {
        for name in ["Authorization", "COOKIE", "X-API-Key", "x-auth-token"] {
            let mut request = RequestSpec::new("GET", "/");
            request
                .headers
                .insert(name.into(), HeaderSource::Literal("test-credential".into()));
            let error = request.prepare(false, false).unwrap_err();
            assert!(!error.contains("test-credential"));
            assert!(error.contains("environment reference"));
        }
    }

    #[test]
    fn duplicate_headers_and_transport_controls_are_rejected() {
        let mut request = RequestSpec::new("GET", "/");
        request
            .headers
            .insert("X-Test".into(), HeaderSource::Literal("one".into()));
        request
            .headers
            .insert("x-test".into(), HeaderSource::Literal("two".into()));
        assert!(request
            .prepare(false, false)
            .unwrap_err()
            .contains("duplicate"));
        for name in [
            "Host",
            "Content-Length",
            "Connection",
            "Transfer-Encoding",
            "Expect",
            "Upgrade",
        ] {
            request.headers.clear();
            request
                .headers
                .insert(name.into(), HeaderSource::Literal("value".into()));
            assert!(request.prepare(false, false).is_err());
        }
    }

    #[test]
    fn newline_headers_and_bad_environment_values_are_not_echoed() {
        let mut request = RequestSpec::new("GET", "/");
        request.headers.insert(
            "x-test".into(),
            HeaderSource::Env {
                env: "TEST_CREDENTIAL".into(),
            },
        );
        let error = request
            .prepare_with(false, false, |_| Some("credential\r\nInjected: yes".into()))
            .unwrap_err();
        assert_eq!(error, "invalid request header value");
        assert!(request.prepare_with(false, false, |_| None).is_err());
        assert!(request
            .prepare_with(false, false, |_| Some(String::new()))
            .is_err());
        request.headers.insert(
            "x-test".into(),
            HeaderSource::Env {
                env: "${SHELL}".into(),
            },
        );
        assert_eq!(
            request
                .prepare_with(false, false, |_| panic!("invalid ref was resolved"))
                .unwrap_err(),
            "invalid secret environment reference"
        );
    }

    #[test]
    fn bearer_credentials_are_resolved_and_marked_sensitive() {
        let mut request = RequestSpec::new("GET", "/private?token=do-not-print");
        request.bearer_env = Some("TEST_CREDENTIAL".into());
        let prepared = request
            .prepare_with(false, false, |name| {
                assert_eq!(name, "TEST_CREDENTIAL");
                Some("opaque-test-token".into())
            })
            .unwrap();
        assert_eq!(
            prepared.request.headers()[header::AUTHORIZATION],
            "Bearer opaque-test-token"
        );
        assert!(prepared.request.headers()[header::AUTHORIZATION].is_sensitive());
        assert!(!format!("{prepared:?}{request:?}{:?}", prepared.redactor)
            .contains("opaque-test-token"));
        assert_eq!(
            prepared.redactor.redact_str("echo opaque-test-token"),
            "echo [REDACTED]"
        );
        request.headers.insert(
            "Authorization".into(),
            HeaderSource::Env {
                env: "ANOTHER_CREDENTIAL".into(),
            },
        );
        assert!(request
            .prepare_with(false, false, |_| Some("token".into()))
            .unwrap_err()
            .contains("cannot be combined"));
    }

    #[tokio::test]
    async fn malformed_json_can_reach_router_and_explicit_null_is_a_body() {
        let mut request = RequestSpec::new("POST", "/");
        request.raw_body = Some("{malformed".into());
        let prepared = request.prepare(true, true).unwrap();
        assert_eq!(
            prepared.request.headers()[header::CONTENT_TYPE],
            "application/json"
        );
        assert_eq!(
            to_bytes(prepared.request.into_body(), MAX_INPUT)
                .await
                .unwrap()
                .as_ref(),
            b"{malformed"
        );
        let request: RequestSpec =
            serde_json::from_value(json!({"method":"POST", "path":"/", "body":null})).unwrap();
        assert_eq!(request.body, Some(Value::Null));
        let prepared = request.prepare(true, true).unwrap();
        assert_eq!(
            to_bytes(prepared.request.into_body(), MAX_INPUT)
                .await
                .unwrap()
                .as_ref(),
            b"null"
        );
    }

    #[test]
    fn all_unsafe_methods_need_both_opt_ins() {
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            let request = RequestSpec::new(method, "/missing");
            for (isolated, allow) in [(false, false), (false, true), (true, false)] {
                assert!(request.prepare(isolated, allow).is_err());
            }
            assert!(request.prepare(true, true).is_ok());
        }
        for method in ["GET", "HEAD", "OPTIONS"] {
            assert!(RequestSpec::new(method, "/").prepare(false, false).is_ok());
        }
    }

    #[test]
    fn remote_targets_and_conflicting_or_oversized_bodies_are_rejected() {
        for path in [
            "https://example.invalid/",
            "//example.invalid/",
            "/#fragment",
        ] {
            assert!(RequestSpec::new("GET", path).prepare(false, false).is_err());
        }
        let mut request = RequestSpec::new("GET", "/");
        request.body = Some(json!({}));
        request.raw_body = Some("text".into());
        assert!(request.prepare(false, false).is_err());
        request.body = None;
        request.raw_body = Some("x".repeat(MAX_INPUT + 1));
        assert!(request.prepare(false, false).is_err());
        request.raw_body = None;
        request.body = Some(json!("x".repeat(MAX_INPUT)));
        assert!(request.prepare(false, false).is_err());
    }

    #[test]
    fn cli_headers_preserve_equals_and_detect_cross_source_duplicates() {
        let headers = parse_headers(&["X-Query=a=b".into()], &[]).unwrap();
        assert!(matches!(&headers["x-query"], HeaderSource::Literal(value) if value == "a=b"));
        assert!(parse_headers(&["x-test=a".into()], &["X-Test=TEST_ENV".into()]).is_err());
        assert!(parse_headers(&["Authorization=do-not-print".into()], &[]).is_err());
        assert!(parse_headers(&[], &["Authorization=TEST_ENV".into()]).is_ok());
    }

    #[test]
    fn redaction_handles_keys_nested_credentials_and_short_secrets() {
        let mut redactor = Redactor::default();
        redactor.add("test-secret".into());
        redactor.add("a".into());
        assert_eq!(
            redactor.redact_str("a test-secret"),
            "[REDACTED] [REDACTED]"
        );
        let mut value = json!({"test-secret": "test-secret", "tokens": [{"password": "untracked-password"}], "ok": 42});
        redactor.sanitize_json(&mut value);
        assert_eq!(value["[REDACTED]"], REDACTED);
        assert_eq!(value["tokens"][0]["p[REDACTED]ssword"], REDACTED);
        assert!(!value.to_string().contains("untracked-password"));
        assert_eq!(value["ok"], 42);
    }

    #[test]
    fn derived_s3_capabilities_are_redacted_in_success_bodies_and_failure_text() {
        let redactor = Redactor::default();
        let signed = "https://storage.example.invalid/bucket/private.bin?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=fixture&X-Amz-Signature=derived-fixture-signature";
        let ordinary = "https://storage.example.invalid/public/file?download=1";
        let mut response = json!({"download": {"url": signed}, "ordinary_url": ordinary});
        redactor.sanitize_json(&mut response);
        assert_eq!(response["download"]["url"], REDACTED);
        assert_eq!(response["ordinary_url"], ordinary);
        assert_eq!(
            redactor.redact_str(&format!(
                "assertion /url expected another value; received {signed}"
            )),
            REDACTED
        );
        assert_eq!(
            redactor.redact_str("https://storage.example.invalid/file?x-aMz-sIgNaTuRe=derived"),
            REDACTED
        );
        for nonsigned in [
            ordinary,
            "https://storage.example.invalid/X-Amz-Signature=value",
            "https://storage.example.invalid/file?label=X-Amz-Signature=value",
        ] {
            assert_eq!(redactor.redact_str(nonsigned), nonsigned);
        }
    }

    #[test]
    fn header_env_and_sensitive_json_values_are_redacted_when_echoed() {
        let mut request = RequestSpec::new("GET", "/");
        request.headers.insert(
            "authorization".into(),
            HeaderSource::Env { env: "AUTH".into() },
        );
        request.headers.insert(
            "cookie".into(),
            HeaderSource::Env {
                env: "COOKIE".into(),
            },
        );
        request.body = Some(json!({"password":"test-password"}));
        let prepared = request
            .prepare_with(false, false, |name| match name {
                "AUTH" => Some("Bearer test-bearer".into()),
                "COOKIE" => Some("session=test-session".into()),
                _ => None,
            })
            .unwrap();
        for value in ["test-bearer", "test-session", "test-password"] {
            assert_eq!(prepared.redactor.redact_str(value), REDACTED);
        }
    }

    #[tokio::test]
    async fn raw_json_credentials_are_redacted_without_changing_wire_bytes() {
        let raw = r#" { "credentials": { "password": "raw-test-password" }, "token": 123456 } "#;
        let mut request = RequestSpec::new("POST", "/");
        request.raw_body = Some(raw.into());
        let prepared = request.prepare(true, true).unwrap();
        assert_eq!(
            prepared
                .redactor
                .redact_str("echo raw-test-password and 123456"),
            "echo [REDACTED] and [REDACTED]"
        );
        let mut echo = json!({"echo": ["raw-test-password", 123456]});
        prepared.redactor.sanitize_json(&mut echo);
        assert_eq!(echo, json!({"echo": [REDACTED, REDACTED]}));
        assert_eq!(
            to_bytes(prepared.request.into_body(), MAX_INPUT)
                .await
                .unwrap()
                .as_ref(),
            raw.as_bytes()
        );
    }

    #[tokio::test]
    async fn malformed_raw_json_is_preserved_for_negative_tests() {
        let raw = "{intentionally malformed JSON";
        let mut request = RequestSpec::new("POST", "/");
        request.raw_body = Some(raw.into());
        let prepared = request.prepare(true, true).unwrap();
        assert_eq!(
            to_bytes(prepared.request.into_body(), MAX_INPUT)
                .await
                .unwrap()
                .as_ref(),
            raw.as_bytes()
        );
    }

    #[test]
    fn unknown_reference_fields_are_rejected() {
        assert!(
            serde_json::from_value::<HeaderSource>(json!({"env":"TOKEN", "literal":"secret"}))
                .is_err()
        );
        assert!(serde_json::from_value::<RequestSpec>(
            json!({"method":"GET", "path":"/", "unknown":true})
        )
        .is_err());
    }

    #[test]
    fn static_validation_accepts_unresolved_references_but_rejects_bad_request_shapes() {
        let mut request = RequestSpec::new("GET", "/private");
        request.bearer_env = Some("APIKIT_VALID_BUT_UNRESOLVED_REFERENCE".into());
        assert!(request.validate().is_ok());
        request.method = "GET\ncredential".into();
        let error = request.validate().unwrap_err();
        assert_eq!(error, "unsupported request method");
        assert!(!error.contains("credential"));
        request.method = "GET".into();
        request.path = "https://example.invalid/private".into();
        assert!(request.validate().is_err());
        request.path = "/private".into();
        request.bearer_env = Some("${SHELL}".into());
        assert_eq!(
            request.validate().unwrap_err(),
            "invalid secret environment reference"
        );
        request.bearer_env = None;
        request.headers.insert(
            "x-test".into(),
            HeaderSource::Literal("value\r\nInjected: yes".into()),
        );
        assert_eq!(
            request.validate().unwrap_err(),
            "invalid request header value"
        );
    }

    #[test]
    fn static_validation_does_not_replace_runtime_write_authorization() {
        let request = RequestSpec::new("POST", "/items");
        assert!(request.validate().is_ok());
        assert!(request.prepare(false, true).is_err());
        assert!(request.prepare(true, false).is_err());
        assert!(request.prepare(true, true).is_ok());
    }

    #[test]
    fn redaction_covers_numeric_echoes_and_bounds_secret_collections() {
        let mut redactor = Redactor::default();
        redactor.add("123456".into());
        let mut value = json!({"echo":123456, "count":2});
        redactor.sanitize_json(&mut value);
        assert_eq!(value["echo"], REDACTED);
        assert_eq!(value["count"], 2);
        for index in 0..=MAX_REDACTION_SECRETS {
            redactor.add(format!("test-secret-{index}"));
        }
        let mut value = json!({"echo":"test-secret-128"});
        redactor.sanitize_json(&mut value);
        assert_eq!(value, REDACTED);
    }

    #[test]
    fn file_input_is_bounded_and_diagnostics_hide_paths() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "apikit-input-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.write_all(b"test fixture").unwrap();
        assert_eq!(read_bounded(&path).unwrap(), b"test fixture");
        file.set_len(MAX_INPUT as u64 + 1).unwrap();
        let error = read_bounded(&path).unwrap_err();
        assert_eq!(error, "CLI input file exceeds input limit");
        assert!(!error.contains(path.to_str().unwrap()));
        drop(file);
        std::fs::remove_file(path).unwrap();
        assert!(read_bounded(&std::env::temp_dir()).is_err());
    }
}
