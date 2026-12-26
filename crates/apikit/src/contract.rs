//! OpenAPI 3.1 export from the same inventory consumed by the HTTP runtime and CLI.
use crate::{Access, Api, AppError, Endpoint};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

pub(crate) type ResponseHeaderMap = BTreeMap<u16, BTreeMap<String, Value>>;

/// A URL major version, independent of the OpenAPI document's release version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct ApiVersion(u16);

impl ApiVersion {
    pub fn new(major: u16) -> Result<Self, AppError> {
        if major == 0 {
            return Err(AppError::Invalid(
                "API major version must be positive".into(),
            ));
        }
        Ok(Self(major))
    }

    pub fn major(self) -> u16 {
        self.0
    }

    pub(crate) fn matches(self, path: &str) -> bool {
        path.strip_prefix('/').and_then(|p| p.split('/').next())
            == Some(format!("v{}", self.0).as_str())
    }
}

/// Announce a migration without changing dispatch or automatically removing a route.
/// Dates are whole Unix seconds; RFC 9745 and RFC 8594 use different wire formats.
#[derive(Clone, Debug, Serialize)]
pub struct Deprecation {
    since: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    sunset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
}

impl Deprecation {
    pub fn new(since_unix_seconds: u64) -> Self {
        Self {
            since: since_unix_seconds,
            sunset: None,
            link: None,
        }
    }

    pub fn sunset(mut self, unix_seconds: u64) -> Self {
        self.sunset = Some(unix_seconds);
        self
    }

    pub fn link(mut self, documentation_url: impl Into<String>) -> Self {
        self.link = Some(documentation_url.into());
        self
    }

    pub(crate) fn headers(&self) -> Result<DeprecationHeaders, AppError> {
        use axum::http::HeaderValue;
        let invalid =
            || AppError::Invalid("invalid deprecation schedule or documentation URL".into());
        // httpdate represents HTTP dates through year 9999. Validate before formatting.
        const MAX_HTTP_DATE: u64 = 253_402_300_799;
        if self.since > MAX_HTTP_DATE
            || self
                .sunset
                .is_some_and(|date| date < self.since || date > MAX_HTTP_DATE)
        {
            return Err(invalid());
        }
        let deprecation =
            HeaderValue::from_str(&format!("@{}", self.since)).map_err(|_| invalid())?;
        let sunset = self
            .sunset
            .map(|date| {
                HeaderValue::from_str(&httpdate::fmt_http_date(
                    UNIX_EPOCH + Duration::from_secs(date),
                ))
                .map_err(|_| invalid())
            })
            .transpose()?;
        let link = self
            .link
            .as_ref()
            .map(|url| {
                let uri = url.parse::<axum::http::Uri>().map_err(|_| invalid())?;
                if url.len() > 2048
                    || uri.scheme_str() != Some("https")
                    || uri.host().is_none()
                    || uri
                        .authority()
                        .is_some_and(|a| !valid_discovery_authority(a.as_str()))
                    || url
                        .bytes()
                        .any(|b| b <= b' ' || matches!(b, b'<' | b'>' | b'"' | b'\\'))
                {
                    return Err(invalid());
                }
                HeaderValue::from_str(&format!("<{url}>; rel=\"deprecation\""))
                    .map_err(|_| invalid())
            })
            .transpose()?;
        Ok(DeprecationHeaders {
            deprecation,
            sunset,
            link,
        })
    }
}

#[derive(Clone)]
pub(crate) struct DeprecationHeaders {
    deprecation: axum::http::HeaderValue,
    sunset: Option<axum::http::HeaderValue>,
    link: Option<axum::http::HeaderValue>,
}

impl DeprecationHeaders {
    pub(crate) fn apply(&self, headers: &mut axum::http::HeaderMap) {
        headers.insert("deprecation", self.deprecation.clone());
        if let Some(sunset) = &self.sunset {
            headers.insert("sunset", sunset.clone());
        }
        if let Some(link) = &self.link {
            headers.append(axum::http::header::LINK, link.clone());
        }
    }

    fn openapi(&self) -> Value {
        let mut headers = Map::new();
        headers.insert("Deprecation".into(), json!({"description":"RFC 9745 deprecation date", "schema":{"type":"string"}, "example":self.deprecation.to_str().expect("validated ASCII")}));
        if let Some(sunset) = &self.sunset {
            headers.insert("Sunset".into(), json!({"description":"RFC 8594 retirement date; removal remains explicit", "schema":{"type":"string"}, "example":sunset.to_str().expect("validated ASCII")}));
        }
        if let Some(link) = &self.link {
            headers.insert("Link".into(), json!({"description":"Deprecation documentation link", "schema":{"type":"string"}, "example":link.to_str().expect("validated ASCII")}));
        }
        Value::Object(headers)
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SecurityScheme {
    Bearer,
    ApiKeyHeader {
        name: String,
    },
    /// One exact, case-sensitive cookie name. Issuance and session verification
    /// remain the responsibility of the configured authenticator/application.
    Cookie {
        name: String,
    },
    OpenIdConnect {
        discovery_url: String,
    },
}

impl SecurityScheme {
    fn key(&self) -> String {
        match self {
            Self::Bearer => "bearerAuth".into(),
            Self::ApiKeyHeader { name } => format!("apiKey_{}", name.to_ascii_lowercase()),
            Self::Cookie { name } => format!("cookie_{name}"),
            Self::OpenIdConnect { .. } => "oidcAuth".into(),
        }
    }
    fn definition(&self) -> Value {
        match self {
            Self::Bearer => json!({"type":"http", "scheme":"bearer"}),
            Self::ApiKeyHeader { name } => {
                json!({"type":"apiKey", "in":"header", "name":name.to_ascii_lowercase()})
            }
            Self::Cookie { name } => json!({"type":"apiKey", "in":"cookie", "name":name}),
            Self::OpenIdConnect { discovery_url } => {
                json!({"type":"openIdConnect", "openIdConnectUrl":discovery_url})
            }
        }
    }
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Bearer => true,
            Self::Cookie { name } => {
                !name.is_empty()
                    && name.len() <= 128
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }
            Self::ApiKeyHeader { name } => {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }
            Self::OpenIdConnect { discovery_url } => {
                if discovery_url.len() > 2048 || discovery_url.contains('#') {
                    return false;
                }
                let Ok(uri) = discovery_url.parse::<axum::http::Uri>() else {
                    return false;
                };
                uri.scheme_str() == Some("https")
                    && uri.host().is_some_and(|host| !host.is_empty())
                    && uri
                        .authority()
                        .is_some_and(|authority| valid_discovery_authority(authority.as_str()))
                    && uri.query().is_none()
            }
        }
    }

    /// Header names are case-insensitive. A generic bearer declaration (including
    /// the existing endpoint macro) can be fulfilled by an OIDC bearer verifier;
    /// exported metadata is then resolved to that verifier's discovery scheme.
    /// Explicit provider metadata must identify the same runtime verifier.
    pub(crate) fn matches_runtime(&self, runtime: &Self) -> bool {
        match (self, runtime) {
            (Self::Bearer, Self::OpenIdConnect { .. }) => true,
            (Self::ApiKeyHeader { name }, Self::ApiKeyHeader { name: actual }) => {
                name.eq_ignore_ascii_case(actual)
            }
            _ => self == runtime,
        }
    }
}

fn valid_discovery_authority(raw: &str) -> bool {
    if raw.contains('@') {
        return false;
    }
    // Uri::port() can report None for an invalid explicit port. Check the raw
    // suffix so an out-of-range or empty port is never treated as absent.
    let port = if raw.starts_with('[') {
        let Some((_, suffix)) = raw.split_once(']') else {
            return false;
        };
        if suffix.is_empty() {
            None
        } else {
            let Some(port) = suffix.strip_prefix(':') else {
                return false;
            };
            Some(port)
        }
    } else {
        raw.split_once(':').map(|(_, port)| port)
    };
    !port.is_some_and(|value| {
        value.is_empty()
            || !value.bytes().all(|byte| byte.is_ascii_digit())
            || value.parse::<u16>().map_or(true, |port| port == 0)
    })
}

pub(crate) fn valid_csrf_header(name: &str) -> bool {
    name.len() <= 128
        && axum::http::HeaderName::from_bytes(name.as_bytes()).is_ok_and(|name| {
            !matches!(
                name.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "host"
                    | "origin"
                    | "referer"
                    | "content-type"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "upgrade"
            )
        })
}

fn valid_response_header_name(name: &str) -> bool {
    name == name.to_ascii_lowercase()
        && name.len() <= 128
        && axum::http::HeaderName::from_bytes(name.as_bytes()).is_ok()
        && !matches!(
            name,
            "content-type"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "upgrade"
                | "trailer"
                | "te"
                | "set-cookie"
                | "location"
                | "www-authenticate"
                | "cache-control"
                | "deprecation"
                | "sunset"
                | "link"
                | "x-request-id"
                | "traceparent"
        )
}

pub(crate) fn valid_response_headers(
    declared: &ResponseHeaderMap,
    status: u16,
    headers: &axum::http::HeaderMap,
) -> bool {
    declared.get(&status).is_none_or(|declared| {
        declared.iter().all(|(name, schema)| {
            let mut values = headers.get_all(name).iter();
            values.next().is_some_and(|value| {
                let length = value.as_bytes().len() as u64;
                value.to_str().is_ok()
                    && length >= schema.get("minLength").and_then(Value::as_u64).unwrap_or(0)
                    && length
                        <= schema
                            .get("maxLength")
                            .and_then(Value::as_u64)
                            .unwrap_or(8192)
            }) && values.next().is_none()
        })
    })
}

pub(crate) fn valid_redirect_location(headers: &axum::http::HeaderMap) -> bool {
    let mut values = headers.get_all(axum::http::header::LOCATION).iter();
    let Some(value) = values.next() else {
        return false;
    };
    if values.next().is_some() || value.as_bytes().len() > 8192 {
        return false;
    }
    let Ok(value) = value.to_str() else {
        return false;
    };
    if value.is_empty() || value.contains('#') || value.contains('\\') {
        return false;
    }
    if value.starts_with('/') {
        return crate::origin_uri(value).is_some();
    }
    let Ok(uri) = value.parse::<axum::http::Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("https")
        && uri.host().is_some_and(|host| !host.is_empty())
        && uri
            .authority()
            .is_some_and(|authority| valid_discovery_authority(authority.as_str()))
}

#[derive(Clone, Debug, Serialize)]
pub struct ResponseContract {
    pub status: u16,
    pub content_type: String,
    /// Shared schema; use `Arc::make_mut` to customize a cloned contract.
    pub schema: Arc<Value>,
}

/// Bounds for an opaque HTTP representation under the existing request owner.
/// Body frames are transport chunks, not application records. These bounds cover
/// logical wire bytes and managed buffers; they are not a process RSS limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ByteStreamContract {
    pub max_bytes: u64,
    pub max_chunk_bytes: usize,
    pub max_buffer_bytes: usize,
}

impl ByteStreamContract {
    pub const fn new(max_bytes: u64, max_chunk_bytes: usize, max_buffer_bytes: usize) -> Self {
        Self {
            max_bytes,
            max_chunk_bytes,
            max_buffer_bytes,
        }
    }

    pub(crate) fn check(&self) -> Result<(), AppError> {
        if self.max_bytes == 0
            || self.max_chunk_bytes == 0
            || self.max_chunk_bytes as u64 > self.max_bytes
            || self.max_buffer_bytes < self.max_chunk_bytes
            || self.max_buffer_bytes > 64 * 1024 * 1024
        {
            return Err(AppError::Invalid(
                "invalid byte stream contract limits".into(),
            ));
        }
        Ok(())
    }

    fn openapi(&self) -> Value {
        json!({
            "schema": {"type": "string", "format": "binary"},
            "x-apikit-byte-stream": {
                "version": 1, "limits": self, "length": "known_or_unknown",
                "framing": "http_body_chunks", "content_encoding": "identity",
                "encoded_bytes_equal_decoded_bytes": true,
                "payload_semantics": "opaque", "generated_sdk_streaming": false
            }
        })
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Contract {
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    pub request_schema: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_bytes: Option<ByteStreamContract>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub request_body_optional: bool,
    /// Backward-compatible JSON schema for Endpoint::success.
    pub response_schema: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_bytes: Option<ByteStreamContract>,
    /// See [`Contract::response_file`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub response_file: bool,
    pub path_parameters: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_schema: Option<Value>,
    pub deprecated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_version: Option<ApiVersion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecation: Option<Deprecation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_schema: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<ResponseContract>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityScheme>,
    /// A native bodyless 302/303 response with a bounded HTTPS or origin-form
    /// Location. Destination authorization remains application-owned.
    #[serde(default, skip_serializing_if = "is_false")]
    pub redirect: bool,
    /// A protocol operation that changes state even when its method is GET.
    /// Generic live tests and automatic smoke requests must not execute it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub protocol_transition: bool,
    /// Prevent storage of every response on this operation, including errors
    /// produced before its handler runs.
    #[serde(default, skip_serializing_if = "is_false")]
    pub private_no_store: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub requires_verified_principal: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub requires_authenticated_context: bool,
    /// Session-bound verification is performed by the authenticator, not by
    /// merely documenting or parsing this header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csrf_header: Option<String>,
    /// Required single-value response headers by status. Presence and bounded
    /// string length are checked at dispatch; schemas also drive offline CLI
    /// checks and OpenAPI. Values and examples are never synthesized.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub response_headers: BTreeMap<u16, BTreeMap<String, Value>>,
    /// See [`Contract::errors`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<crate::ErrorFormat>,
}
impl Contract {
    /// The form of the errors of this route that are not its handler's own answer,
    /// instead of [`Api::errors`] or problem documents. An unknown path and a method
    /// the path does not have belong to no route.
    ///
    /// [`Self::problem`] then declares an error in this form. If the handler answers
    /// with the same status and content type itself, declare that with
    /// [`Self::response`] and a schema for both.
    pub fn errors(mut self, format: crate::ErrorFormat) -> Self {
        self.errors = Some(format);
        self
    }

    /// Put what clients get in place of the declared problem documents.
    pub(crate) fn describe_errors(&mut self) {
        let Some(format) = &self.errors else {
            return;
        };
        let (problems, mut declared): (Vec<_>, Vec<_>) = std::mem::take(&mut self.responses)
            .into_iter()
            .partition(|response| {
                response.content_type == "application/problem+json"
                    && response.schema == shared_problem_schema(response.status)
            });
        for problem in problems {
            let (status, content_type) = (format.sent(problem.status), format.content_type());
            if !declared
                .iter()
                .any(|own| own.status == status && own.content_type == content_type)
            {
                declared.push(ResponseContract {
                    status,
                    content_type: content_type.into(),
                    schema: format.schema().clone(),
                });
            }
        }
        self.responses = declared;
    }

    /// Resolve the same security metadata for borrowed validation and exported
    /// endpoints. An incompatible declaration is retained so check rejects it.
    pub(crate) fn effective_security<'a>(
        &'a self,
        access: &Access,
        actual: Option<&'a SecurityScheme>,
    ) -> Option<&'a SecurityScheme> {
        if *access != Access::Public {
            if let Some(actual) = actual {
                if self
                    .security
                    .as_ref()
                    .is_none_or(|declared| declared.matches_runtime(actual))
                {
                    return Some(actual);
                }
            }
        }
        self.security.as_ref()
    }

    pub fn redirect(mut self) -> Self {
        self.redirect = true;
        self
    }

    pub fn protocol_transition(mut self) -> Self {
        self.protocol_transition = true;
        self
    }

    pub fn private_no_store(mut self) -> Self {
        self.private_no_store = true;
        self
    }

    pub fn requires_verified_principal(mut self) -> Self {
        self.requires_verified_principal = true;
        self
    }

    pub fn requires_authenticated_context(mut self) -> Self {
        self.requires_authenticated_context = true;
        self.requires_verified_principal = true;
        self
    }

    pub fn csrf(mut self, header: impl Into<String>) -> Self {
        self.csrf_header = Some(header.into().to_ascii_lowercase());
        self.requires_verified_principal = true;
        self
    }

    pub fn response_header(mut self, status: u16, name: impl Into<String>, schema: Value) -> Self {
        self.response_headers
            .entry(status)
            .or_default()
            .insert(name.into().to_ascii_lowercase(), schema);
        self
    }

    /// Validate required single-value response headers and their bounded string
    /// lengths without consuming the body. A redirect also needs a syntactically
    /// safe Location; this does not authorize the destination or follow it.
    pub fn check_response_headers(
        &self,
        status: u16,
        success: u16,
        headers: &axum::http::HeaderMap,
    ) -> Result<(), AppError> {
        if self.redirect && status == success && !valid_redirect_location(headers) {
            return Err(AppError::Invalid(
                "invalid declared redirect response".into(),
            ));
        }
        if !valid_response_headers(&self.response_headers, status, headers) {
            return Err(AppError::Invalid("invalid declared response header".into()));
        }
        Ok(())
    }

    /// Declare the managed opaque request representation. Incompatible JSON,
    /// schema buffering and traffic reuse policies are rejected during check/build.
    pub fn request_bytes(mut self, limits: ByteStreamContract) -> Self {
        self.request_bytes = Some(limits);
        self
    }

    /// Declare an opaque response at the endpoint's success status.
    pub fn response_bytes(mut self, limits: ByteStreamContract) -> Self {
        self.response_bytes = Some(limits);
        self
    }

    /// The route is a GET that answers with a
    /// [`FileReply`](crate::files::FileReply): with 200, or as the request asks
    /// with 206, 304, 412 or 416. Needs the feature `files`.
    pub fn response_file(mut self) -> Self {
        self.response_file = true;
        self
    }

    pub fn has_byte_streams(&self) -> bool {
        self.request_bytes.is_some() || self.response_bytes.is_some()
    }

    pub fn operation(mut self, id: impl Into<String>, summary: impl Into<String>) -> Self {
        self.operation_id = Some(id.into());
        self.summary = Some(summary.into());
        self
    }
    pub fn request_json(mut self, schema: Value) -> Self {
        self.request_schema = Some(schema);
        self.request_body_optional = false;
        self
    }
    pub fn optional_request_json(mut self, schema: Value) -> Self {
        self.request_schema = Some(schema);
        self.request_body_optional = true;
        self
    }
    pub fn response_json(mut self, schema: Value) -> Self {
        self.response_schema = Some(schema);
        self
    }
    pub fn response(mut self, status: u16, content_type: impl Into<String>, schema: Value) -> Self {
        self.responses.push(ResponseContract {
            status,
            content_type: content_type.into(),
            schema: Arc::new(schema),
        });
        self
    }
    pub fn problem(mut self, status: u16) -> Self {
        self.responses.push(ResponseContract {
            status,
            content_type: "application/problem+json".into(),
            schema: shared_problem_schema(status),
        });
        self
    }
    pub fn security(mut self, scheme: SecurityScheme) -> Self {
        self.security = Some(scheme);
        self
    }
    pub fn query(mut self, schema: Value) -> Self {
        self.query_schema = Some(schema);
        self
    }
    pub fn path_parameter(mut self, name: impl Into<String>, schema: Value) -> Self {
        self.path_parameters.insert(name.into(), schema);
        self
    }
    /// A named path struct, or a scalar model for a route with one capture.
    pub fn path_model(mut self, schema: Value) -> Self {
        self.path_schema = Some(schema);
        self
    }
    pub fn version(mut self, version: ApiVersion) -> Self {
        self.api_version = Some(version);
        self
    }
    /// The version that the path begins with, for routes the package makes itself.
    #[cfg(feature = "files")]
    pub(crate) fn version_of(mut self, path: &str) -> Self {
        let first = path.strip_prefix("/v").and_then(|it| it.split('/').next());
        let version = first.and_then(|it| ApiVersion::new(it.parse().ok()?).ok());
        self.api_version = version.filter(|version| version.matches(path));
        self
    }
    pub fn deprecation(mut self, policy: Deprecation) -> Self {
        self.deprecated = true;
        self.deprecation = Some(policy);
        self
    }
    pub fn deprecated(mut self) -> Self {
        self.deprecated = true;
        self
    }
    /// Resolve schema-derived names once from the same route contract used by export.
    pub fn resolved_path_parameters(
        &self,
        path: &str,
    ) -> Result<BTreeMap<String, Value>, AppError> {
        let Some(model) = &self.path_schema else {
            return Ok(self.path_parameters.clone());
        };
        let invalid =
            || AppError::Invalid("path model must match the route's scalar captures".into());
        if !self.path_parameters.is_empty() || !schema_shape(model) {
            return Err(invalid());
        }
        let names: BTreeSet<_> = captures(path).collect();
        let mut result = BTreeMap::new();
        if model.get("type").and_then(Value::as_str) == Some("object") {
            let properties = model
                .get("properties")
                .and_then(Value::as_object)
                .ok_or_else(invalid)?;
            if properties
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                != names
            {
                return Err(invalid());
            }
            for (name, property) in properties {
                let mut property = property.clone();
                let object = property.as_object_mut().ok_or_else(invalid)?;
                for definitions in ["$defs", "definitions"] {
                    if let Some(value) = model.get(definitions) {
                        object.insert(definitions.into(), value.clone());
                    }
                }
                if !scalar_parameter(&property) {
                    return Err(invalid());
                }
                result.insert(name.clone(), property);
            }
        } else {
            if names.len() != 1 || !scalar_parameter(model) {
                return Err(invalid());
            }
            result.insert(
                names.into_iter().next().expect("one capture").to_owned(),
                model.clone(),
            );
        }
        Ok(result)
    }
    /// Standalone schemas retain local references for offline CLI validation.
    pub fn response_schemas(&self, status: u16, success: u16) -> Vec<(&str, &Value)> {
        let mut schemas = Vec::new();
        if status == success {
            if let Some(schema) = &self.response_schema {
                schemas.push(("application/json", schema));
            }
        }
        schemas.extend(
            self.responses
                .iter()
                .filter(|r| r.status == status)
                .map(|r| (r.content_type.as_str(), r.schema.as_ref())),
        );
        schemas
    }
}

/// The controlled problem body, not a promise about arbitrary application-owned errors.
pub fn problem_schema() -> Value {
    json!({
        "type": "object",
        "required": ["type", "title", "status", "code", "detail"],
        "properties": {
            "type": {"type":"string"},
            "title": {"type":"string"},
            "status": {"type":"integer", "minimum":400, "maximum":599},
            "code": {"type":"string"},
            "detail": {"type":"string"},
            "instance": {"type":"string"},
            "request_id": {"type":"string"}
        }
    })
}

fn shared_problem_schema(status: u16) -> Arc<Value> {
    // Only standard error statuses are interned. Each slot initializes on first
    // use; arbitrary caller-supplied schemas/statuses cannot grow this cache.
    static SCHEMAS: [OnceLock<Arc<Value>>; 200] = [const { OnceLock::new() }; 200];
    let make_schema = || {
        let mut schema = problem_schema();
        schema["properties"]["status"]["const"] = json!(status);
        Arc::new(schema)
    };
    if (400..600).contains(&status) {
        Arc::clone(SCHEMAS[usize::from(status - 400)].get_or_init(make_schema))
    } else {
        // Preserve ordinary contract validation for every other supplied status.
        make_schema()
    }
}

fn captures(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
}

fn scalar_parameter(schema: &Value) -> bool {
    let mut node = schema;
    // Recursive aliases do not have a finite scalar path representation.
    for _ in 0..64 {
        if let Some(reference) = node.get("$ref").and_then(Value::as_str) {
            let Some(target) = reference.strip_prefix('#').and_then(|p| schema.pointer(p)) else {
                return false;
            };
            node = target;
        } else {
            return matches!(
                node.get("type").and_then(Value::as_str),
                Some("string" | "integer" | "number" | "boolean")
            );
        }
    }
    false
}

/// Bound registrations before recursive traversal or compilation.
pub(crate) fn document_within_bounds(document: &Value) -> bool {
    document_within_budget(document, 1024 * 1024)
}

pub(crate) fn document_within_budget(document: &Value, byte_limit: usize) -> bool {
    // The fixed depth bound limits this traversal to 65 nested visits. Walking one
    // child at a time avoids allocating a work list proportional to the width
    // of every validated request/response, without changing any document limit.
    fn visit(
        value: &Value,
        depth: usize,
        nodes: &mut usize,
        bytes: &mut usize,
        byte_limit: usize,
    ) -> bool {
        *nodes += 1;
        if *nodes > 16_384 || depth > 64 {
            return false;
        }
        match value {
            Value::Object(object) => {
                if object.len() > 16_384 || (depth == 64 && !object.is_empty()) {
                    return false;
                }
                for (key, child) in object {
                    *bytes = bytes.saturating_add(key.len());
                    if *bytes > byte_limit || !visit(child, depth + 1, nodes, bytes, byte_limit) {
                        return false;
                    }
                }
            }
            Value::Array(array) => {
                if array.len() > 16_384 || (depth == 64 && !array.is_empty()) {
                    return false;
                }
                if !array
                    .iter()
                    .all(|child| visit(child, depth + 1, nodes, bytes, byte_limit))
                {
                    return false;
                }
            }
            Value::String(value) => *bytes = bytes.saturating_add(value.len()),
            _ => *bytes = bytes.saturating_add(32),
        }
        *bytes <= byte_limit
    }
    visit(document, 0, &mut 0, &mut 0, byte_limit)
}

fn valid_media(media: &str) -> bool {
    let Some((kind, subtype)) = media.split_once('/') else {
        return false;
    };
    [kind, subtype].into_iter().all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"!#$&^_.+-".contains(&b))
    })
}

// Only walk schema-bearing positions, never instance data such as examples or const.
const MAP_KEYS: &[&str] = &[
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
];
const ARRAY_KEYS: &[&str] = &["allOf", "anyOf", "oneOf", "prefixItems"];
const SINGLE_KEYS: &[&str] = &[
    "items",
    "additionalProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "contains",
    "not",
    "if",
    "then",
    "else",
    "propertyNames",
    "contentSchema",
];

fn walk_schema(schema: &Value, visit: &mut impl FnMut(&Value) -> bool) -> bool {
    if !visit(schema) {
        return false;
    }
    let Some(obj) = schema.as_object() else {
        return schema.is_boolean();
    };
    for key in MAP_KEYS {
        if let Some(children) = obj.get(*key) {
            let Some(children) = children.as_object() else {
                return false;
            };
            if !children.values().all(|child| walk_schema(child, visit)) {
                return false;
            }
        }
    }
    for key in ARRAY_KEYS {
        if let Some(children) = obj.get(*key) {
            let Some(children) = children.as_array() else {
                return false;
            };
            if !children.iter().all(|child| walk_schema(child, visit)) {
                return false;
            }
        }
    }
    SINGLE_KEYS
        .iter()
        .all(|key| obj.get(*key).is_none_or(|child| walk_schema(child, visit)))
}

pub(crate) fn schema_shape(schema: &Value) -> bool {
    if !document_within_bounds(schema) {
        return false;
    }
    walk_schema(schema, &mut |node| {
        let Some(obj) = node.as_object() else {
            return node.is_boolean();
        };
        if [
            "$id",
            "$anchor",
            "$dynamicAnchor",
            "$dynamicRef",
            "$recursiveRef",
            "$vocabulary",
        ]
        .iter()
        .any(|key| obj.contains_key(*key))
        {
            return false;
        }
        if obj.get("$schema").is_some_and(|dialect| {
            !matches!(
                dialect.as_str(),
                Some(
                    "https://json-schema.org/draft/2020-12/schema"
                        | "https://json-schema.org/draft/2020-12/schema#"
                )
            )
        }) {
            return false;
        }
        if let Some(reference) = obj.get("$ref") {
            let Some(pointer) = reference.as_str().and_then(|r| r.strip_prefix('#')) else {
                return false;
            };
            if pointer.contains('%') || (!pointer.is_empty() && !pointer.starts_with('/')) {
                return false;
            }
            let mut bytes = pointer.bytes();
            while let Some(byte) = bytes.next() {
                if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
                    return false;
                }
            }
            // Restrict references to the root or top-level definitions, which
            // are schema positions rather than arbitrary annotations.
            if !pointer.is_empty()
                && !pointer.starts_with("/$defs/")
                && !pointer.starts_with("/definitions/")
            {
                return false;
            }
            return schema
                .pointer(pointer)
                .is_some_and(|target| target.is_object() || target.is_boolean());
        }
        true
    })
}

fn pointer_token(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

/// The inventory stores standalone Draft 2020-12 schemas. When embedding them
/// in OpenAPI, rebase local refs against the actual document location.
pub(crate) fn map_schema(schema: &mut Value, visit: &mut impl FnMut(&mut Map<String, Value>)) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    visit(obj);
    for key in MAP_KEYS {
        if let Some(children) = obj.get_mut(*key).and_then(Value::as_object_mut) {
            for child in children.values_mut() {
                map_schema(child, visit);
            }
        }
    }
    for key in ARRAY_KEYS {
        if let Some(children) = obj.get_mut(*key).and_then(Value::as_array_mut) {
            for child in children {
                map_schema(child, visit);
            }
        }
    }
    for key in SINGLE_KEYS {
        if let Some(child) = obj.get_mut(*key) {
            map_schema(child, visit);
        }
    }
}

fn schema_component_key(schema: &Value, origin: &str, local: &str) -> String {
    let title = schema
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| local.rsplit('/').next().filter(|name| !name.is_empty()))
        .unwrap_or("Root");
    let title: String = title
        .chars()
        .take(32)
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect();
    let mut digest = Sha256::new();
    digest.update(b"apikit-openapi-component-v1");
    for part in [origin, local] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    format!("Schema_{title}_{:x}", digest.finalize())
}

// Only definitions reachable through actual schema refs are exported. Instance
// values under examples/default/const are not schemas and must stay byte-for-byte
// equivalent. Removing definitions before the walker descends avoids copying
// unreferenced definitions and never changes their original registry owner.
fn without_definitions(schema: &Value, pending: &mut BTreeSet<String>) -> Value {
    let mut schema = schema.clone();
    map_schema(&mut schema, &mut |object| {
        object.remove("$defs");
        object.remove("definitions");
        if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
            pending.insert(reference.to_owned());
        }
    });
    schema
}

/// Export-only normalization: local references become direct reusable OpenAPI
/// components. Standalone registry schemas retain their own local reference root.
fn embedded(
    schema: &Value,
    origin: &str,
    components: &mut Map<String, Value>,
) -> Result<Value, AppError> {
    let invalid =
        || AppError::Invalid("invalid OpenAPI schema reference or component collision".into());
    let mut pending = BTreeSet::new();
    let mut root = without_definitions(schema, &mut pending);
    let mut names = BTreeMap::new();
    let mut definitions = BTreeMap::new();
    while let Some(reference) = pending.pop_first() {
        if names.contains_key(&reference) {
            continue;
        }
        let local = reference.strip_prefix('#').ok_or_else(invalid)?;
        let target = schema.pointer(local).ok_or_else(invalid)?;
        let name = schema_component_key(target, origin, local);
        if components.contains_key(&name) || definitions.contains_key(&name) {
            return Err(invalid());
        }
        names.insert(reference, name.clone());
        definitions.insert(name, without_definitions(target, &mut pending));
    }
    let mut rewrite = |object: &mut Map<String, Value>| {
        if let Some(reference) = object.get_mut("$ref") {
            if let Some(name) = reference
                .as_str()
                .and_then(|reference| names.get(reference))
            {
                *reference = json!(format!("#/components/schemas/{name}"));
            }
        }
    };
    map_schema(&mut root, &mut rewrite);
    for (name, mut definition) in definitions {
        map_schema(&mut definition, &mut rewrite);
        components.insert(name, definition);
    }
    Ok(root)
}

// Parameter values are carried as strings in the URL. Optional absence is an
// omitted parameter, never a JSON null token. Inline finite scalar aliases at
// this boundary because the pinned Rust generator miscompiles referenced query
// scalar/enum types. Keep the authoritative standalone schema unchanged.
fn inline_query_scalar(
    schema: &Value,
    root: &Value,
    optional: bool,
    depth: usize,
) -> Option<Value> {
    if depth > 64 {
        return None;
    }
    let mut object = schema.as_object()?.clone();
    if let Some(reference) = object.remove("$ref") {
        let target = root.pointer(reference.as_str()?.strip_prefix('#')?)?;
        let target = inline_query_scalar(target, root, optional, depth + 1)?;
        let mut resolved = target.as_object()?.clone();
        // Overlapping constraints cannot be replaced: their semantics are an
        // intersection. Leave complex cases to the original reference exporter.
        for (key, value) in object {
            if let Some(previous) = resolved.get(&key) {
                if previous != &value
                    && !matches!(key.as_str(), "title" | "description" | "default")
                {
                    return None;
                }
            }
            resolved.insert(key, value);
        }
        object = resolved;
    }
    for keyword in ["anyOf", "oneOf"] {
        if let Some(variants) = object.get(keyword) {
            let variants = variants.as_array()?;
            if !optional || variants.len() != 2 {
                return None;
            }
            let non_null: Vec<_> = variants
                .iter()
                .filter(|variant| **variant != json!({"type":"null"}))
                .collect();
            if non_null.len() != 1 {
                return None;
            }
            let scalar = inline_query_scalar(non_null[0], root, false, depth + 1)?;
            let mut resolved = scalar.as_object()?.clone();
            object.remove(keyword);
            for (key, value) in object {
                if let Some(previous) = resolved.get(&key) {
                    if previous != &value
                        && !matches!(key.as_str(), "title" | "description" | "default")
                    {
                        return None;
                    }
                }
                resolved.insert(key, value);
            }
            object = resolved;
        }
    }
    if let Some(types) = object.get("type").and_then(Value::as_array) {
        if !optional || types.len() != 2 || !types.iter().any(|ty| ty == "null") {
            return None;
        }
        let scalar = types.iter().find(|ty| *ty != "null")?.clone();
        object.insert("type".into(), scalar);
    }
    if !matches!(
        object.get("type").and_then(Value::as_str),
        Some("string" | "integer" | "number" | "boolean")
    ) {
        return None;
    }
    if object
        .keys()
        .any(|key| matches!(key.as_str(), "allOf" | "not" | "if" | "then" | "else"))
    {
        return None;
    }
    if optional {
        if object.get("default") == Some(&Value::Null) {
            object.remove("default");
        }
        if let Some(values) = object.get_mut("enum").and_then(Value::as_array_mut) {
            values.retain(|value| !value.is_null());
        }
    }
    // Scalar parameter titles are aliases, not object model definitions.
    // Keep constraints, descriptions, defaults and actual enum values intact.
    object.remove("title");
    object.remove("$schema");
    object.remove("$defs");
    object.remove("definitions");
    Some(Value::Object(object))
}

fn query_wire_schema(query: &Value) -> Value {
    let mut normalized = query.clone();
    let required = query.get("required").and_then(Value::as_array);
    if let Some(properties) = normalized
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        for (name, schema) in properties {
            // The compatibility fix is only for referenced scalar/enum models.
            // Already-inline parameters are supported by the existing SDK
            // generator; preserve their nullable shape and annotations exactly.
            let mut has_reference = false;
            walk_schema(schema, &mut |node| {
                has_reference |= node.get("$ref").is_some();
                true
            });
            if !has_reference {
                continue;
            }
            let optional = !required.is_some_and(|names| {
                names
                    .iter()
                    .any(|item| item.as_str() == Some(name.as_str()))
            });
            if let Some(inline) = inline_query_scalar(schema, query, optional, 0) {
                *schema = inline;
            }
        }
    }
    normalized
}

pub(crate) fn check_contracts<'a>(
    endpoints: impl IntoIterator<Item = &'a Endpoint>,
    authenticated_security: Option<&SecurityScheme>,
) -> Result<(), AppError> {
    let mut ids = std::collections::HashSet::new();
    // The bearer definition is constant. Cookie and API key names are
    // encoded in their keys, including header case folding. Only the shared
    // oidcAuth key can represent two different definitions.
    let mut oidc_url = None;
    for endpoint in endpoints {
        let contract = &endpoint.contract;
        if contract.has_byte_streams() {
            if !cfg!(feature = "byte-streams") {
                return Err(AppError::Invalid(
                    "byte stream contract requires byte-streams feature".into(),
                ));
            }
            for limits in [contract.request_bytes, contract.response_bytes]
                .into_iter()
                .flatten()
            {
                limits.check()?;
            }
            if contract.request_bytes.is_some()
                && (contract.request_schema.is_some() || contract.request_body_optional)
                || contract.response_bytes.is_some()
                    && (contract.response_schema.is_some()
                        || matches!(endpoint.success, 204 | 205 | 304)
                        || contract
                            .responses
                            .iter()
                            .any(|response| response.status == endpoint.success))
            {
                return Err(AppError::Invalid(
                    "invalid byte stream contract representation combination".into(),
                ));
            }
        }
        if contract.response_file {
            if !cfg!(feature = "files") {
                return Err(AppError::Invalid(
                    "a file route requires the feature files".into(),
                ));
            }
            if endpoint.method != crate::HttpMethod::Get
                || endpoint.success != 200
                || contract.response_schema.is_some()
                || contract.has_byte_streams()
                || contract.redirect
                || contract
                    .responses
                    .iter()
                    .any(|response| matches!(response.status, 200 | 206 | 304))
            {
                return Err(AppError::Invalid(format!(
                    "file route {} must be a GET with success 200 and no other representation",
                    endpoint.path
                )));
            }
        }
        let invalid =
            || AppError::Invalid(format!("invalid contract schema for {}", endpoint.path));
        if let Some(id) = &contract.operation_id {
            if id.trim().is_empty() || !ids.insert(id.as_str()) {
                return Err(AppError::Invalid("empty or duplicate operation ID".into()));
            }
        }
        if contract.request_body_optional && contract.request_schema.is_none() {
            return Err(invalid());
        }
        if contract.redirect
            && (!matches!(endpoint.success, 302 | 303)
                || contract.response_schema.is_some()
                || contract.response_bytes.is_some()
                || contract
                    .responses
                    .iter()
                    .any(|response| response.status == endpoint.success))
        {
            return Err(AppError::Invalid(
                "redirect requires a bodyless 302 or 303 contract".into(),
            ));
        }
        if contract
            .csrf_header
            .as_ref()
            .is_some_and(|name| !valid_csrf_header(name))
        {
            return Err(AppError::Invalid("invalid CSRF header declaration".into()));
        }
        if contract
            .response_headers
            .values()
            .map(BTreeMap::len)
            .sum::<usize>()
            > 64
            || contract.response_headers.iter().any(|(status, headers)| {
                !(200..600).contains(status)
                    || headers.iter().any(|(name, schema)| {
                        !valid_response_header_name(name)
                            || !document_within_budget(schema, 16 * 1024)
                            || !schema_shape(schema)
                            || schema.get("type").and_then(Value::as_str) != Some("string")
                            || ["minLength", "maxLength"].iter().any(|key| {
                                schema
                                    .get(key)
                                    .is_some_and(|value| value.as_u64().is_none_or(|n| n > 8192))
                            })
                            || schema.get("minLength").and_then(Value::as_u64).unwrap_or(0)
                                > schema
                                    .get("maxLength")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(8192)
                    })
            })
        {
            return Err(AppError::Invalid(
                "invalid response header declaration".into(),
            ));
        }
        if contract
            .api_version
            .is_some_and(|v| !v.matches(&endpoint.path))
        {
            return Err(AppError::Invalid(
                "route path does not match its declared API major version".into(),
            ));
        }
        if let Some(policy) = &contract.deprecation {
            if !contract.deprecated {
                return Err(AppError::Invalid(
                    "deprecation schedule requires deprecated route".into(),
                ));
            }
            policy.headers()?;
        }
        if contract.path_schema.is_some() || !contract.path_parameters.is_empty() {
            let resolved;
            let parameters = if contract.path_schema.is_some() {
                resolved = contract.resolved_path_parameters(&endpoint.path)?;
                &resolved
            } else {
                &contract.path_parameters
            };
            let names: BTreeSet<_> = captures(&endpoint.path).collect();
            if parameters
                .iter()
                .any(|(name, schema)| !names.contains(name.as_str()) || !schema_shape(schema))
            {
                return Err(invalid());
            }
        }
        if contract
            .request_schema
            .as_ref()
            .is_some_and(|v| !schema_shape(v))
            || contract
                .response_schema
                .as_ref()
                .is_some_and(|v| !schema_shape(v))
        {
            return Err(invalid());
        }
        if let Some(query) = &contract.query_schema {
            if !schema_shape(query)
                || query.get("type") != Some(&json!("object"))
                || !query.get("properties").is_some_and(Value::is_object)
            {
                return Err(invalid());
            }
        }
        let security = contract.effective_security(&endpoint.access, authenticated_security);
        if security.is_some_and(|scheme| endpoint.access == Access::Public || !scheme.valid()) {
            return Err(AppError::Invalid("invalid security declaration".into()));
        }
        if let Some(SecurityScheme::OpenIdConnect { discovery_url }) = security {
            if oidc_url
                .replace(discovery_url)
                .is_some_and(|previous| previous != discovery_url)
            {
                return Err(AppError::Invalid(
                    "conflicting security declarations".into(),
                ));
            }
        }
        let mut pairs = std::collections::HashSet::new();
        if contract.response_schema.is_some() {
            pairs.insert((endpoint.success, "application/json"));
            if matches!(endpoint.success, 204 | 205) {
                return Err(invalid());
            }
        }
        for response in &contract.responses {
            if !(200..600).contains(&response.status)
                || matches!(response.status, 204 | 205 | 304)
                || !valid_media(&response.content_type)
                || !schema_shape(&response.schema)
                || !pairs.insert((response.status, response.content_type.as_str()))
            {
                return Err(invalid());
            }
        }
        if let Some(format) = &contract.errors {
            check_error_format(format)?;
        }
    }
    Ok(())
}

pub(crate) fn check_error_format(format: &crate::ErrorFormat) -> Result<(), AppError> {
    if valid_media(format.content_type())
        && schema_shape(format.schema())
        && format.valid_statuses()
    {
        return Ok(());
    }
    Err(AppError::Invalid(
        "invalid content type, schema or status of an error format".into(),
    ))
}

impl Api {
    pub fn openapi(&self) -> Result<Value, AppError> {
        self.check()?;
        let mut paths = Map::new();
        let mut schemes = Map::new();
        let mut components = Map::new();
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let connections = self.connection_contracts();
        let mut endpoints = self.endpoints();
        #[cfg(feature = "grpc")]
        endpoints.retain(|endpoint| !self.is_grpc(endpoint));
        // Folders: a path has no way to say "and everything below".
        endpoints.retain(|endpoint| !endpoint.path.contains("{*"));
        endpoints.sort_by(|a, b| (&a.path, a.method.as_str()).cmp(&(&b.path, b.method.as_str())));
        for endpoint in endpoints {
            let contract = &endpoint.contract;
            let method = endpoint.method.as_str().to_ascii_lowercase();
            let base = format!("/paths/{}/{}", pointer_token(&endpoint.path), method);
            let mut operation = Map::new();
            if let Some(id) = &contract.operation_id {
                operation.insert("operationId".into(), json!(id));
            }
            if let Some(summary) = &contract.summary {
                operation.insert("summary".into(), json!(summary));
            }
            if contract.deprecated {
                operation.insert("deprecated".into(), json!(true));
            }
            if let Some(version) = contract.api_version {
                operation.insert("x-apikit-api-major-version".into(), json!(version.major()));
            }
            if let Some(policy) = &contract.deprecation {
                operation.insert("x-apikit-deprecation".into(), json!(policy));
            }
            operation.insert("x-apikit-access".into(), json!(endpoint.access));
            if contract.protocol_transition {
                operation.insert("x-apikit-protocol-transition".into(), json!(true));
            }
            if contract.private_no_store {
                operation.insert("x-apikit-private-no-store".into(), json!(true));
            }
            if contract.requires_verified_principal {
                operation.insert("x-apikit-requires-verified-principal".into(), json!(true));
            }
            if contract.requires_authenticated_context {
                operation.insert(
                    "x-apikit-requires-authenticated-context".into(),
                    json!(true),
                );
            }
            if let Some(header) = &contract.csrf_header {
                operation.insert(
                    "x-apikit-csrf".into(),
                    json!({"header":header, "verification":"session_bound_authenticator"}),
                );
            }
            if contract.has_byte_streams() {
                operation.insert(
                    "x-apikit-byte-stream".into(),
                    json!({
                        "version": 1, "request": contract.request_bytes,
                        "response": contract.response_bytes, "representation": "opaque_bytes",
                        "content_encoding": "identity", "credential_expiry": "immutable_principal",
                        "online_revocation": false, "generated_sdk_streaming": false
                    }),
                );
            }
            #[cfg(any(feature = "websocket", feature = "sse"))]
            if let Some(connection) = connections.iter().find(|connection| {
                connection.endpoint.method == endpoint.method
                    && connection.endpoint.path == endpoint.path
            }) {
                let mut realtime = json!({
                        "transport": connection.transport,
                        "incoming_rust_type": connection.incoming_type,
                        "outgoing_rust_type": connection.outgoing_type,
                        "encoding": connection.codec,
                        "framing": connection.framing,
                        "max_message_bytes": connection.max_message_bytes,
                        "max_buffered_bytes": connection.max_buffered_bytes,
                        "capacity": connection.capacity,
                        "online_revocation": false,
                        "http_deadline": "handshake_only",
                        "message_schemas": "not_exported",
                });
                if let Some(sign_in) = &connection.sign_in {
                    realtime["sign_in"] = json!(sign_in);
                }
                operation.insert("x-apikit-realtime".into(), realtime);
            }
            if let Some(policy) = &endpoint.policy {
                operation.insert("x-apikit-policy".into(), json!(policy));
            }
            if endpoint.access == Access::Public {
                operation.insert("security".into(), json!([]));
            } else {
                operation.insert("x-apikit-protected".into(), json!(true));
                operation.insert(
                    "x-apikit-verified-principal".into(),
                    json!(self.has_verified_authentication()),
                );
                if let Some(scheme) = &contract.security {
                    let key = scheme.key();
                    schemes.insert(key.clone(), scheme.definition());
                    operation.insert("security".into(), json!([{(key): []}]));
                } else {
                    operation.insert("x-apikit-security-unspecified".into(), json!(true));
                }
            }
            if let Some(policy) = self.authorization_for(&endpoint) {
                operation.insert(
                    "x-apikit-authorization".into(),
                    json!({
                        "deny_all": policy.is_deny_all(),
                        "roles_all": policy.required_roles().iter().map(|role| role.as_str()).collect::<Vec<_>>(),
                        "permissions_all": policy.required_permissions().iter().map(|permission| permission.as_str()).collect::<Vec<_>>(),
                        "tenant_required": policy.requires_tenant(),
                        // The configured tenant ID is intentionally not disclosed.
                        "fixed_tenant": policy.required_tenant().is_some(),
                        "resource_kind": policy.required_resource_kind().map(|kind| kind.as_str()),
                        "same_tenant": policy.requires_same_tenant(),
                        "owner_only": policy.requires_owner(),
                        "resource_required": policy.requires_resource(),
                    }),
                );
            }
            let path_parameters = contract.resolved_path_parameters(&endpoint.path)?;
            let mut params = Vec::new();
            // Path schema properties resolve into a BTreeMap. Emit captures in
            // URI order, independently of the input schema object's ordering.
            for (i, name) in captures(&endpoint.path).enumerate() {
                let schema = match path_parameters.get(name) {
                    Some(schema) => embedded(
                        schema,
                        &format!("{base}/parameters/{i}/schema"),
                        &mut components,
                    )?,
                    None => json!({}),
                };
                params
                    .push(json!({"name": name, "in": "path", "required": true, "schema": schema}));
            }
            if let Some(query) = &contract.query_schema {
                // The origin is an identity namespace, never a traversal index.
                // Copy normalized properties inline so generators need not
                // interpret refs into another component's /properties member.
                let query = embedded(
                    &query_wire_schema(query),
                    &format!("{base}/query/schema"),
                    &mut components,
                )?;
                let required = query.get("required").and_then(Value::as_array);
                if let Some(properties) = query.get("properties").and_then(Value::as_object) {
                    // serde_json/preserve_order can be enabled transitively.
                    // Object insertion order must not change a parameter array.
                    let mut properties: Vec<_> = properties.iter().collect();
                    properties.sort_unstable_by_key(|(name, _)| *name);
                    for (key, schema) in properties {
                        let mandatory = required.is_some_and(|items| {
                            items.iter().any(|v| v.as_str() == Some(key.as_str()))
                        });
                        params.push(json!({"name":key, "in":"query", "required":mandatory,
                            "schema":schema}));
                    }
                }
            }
            let mut headers = self.request_headers(endpoint.method, &endpoint.path);
            headers.sort_by(|left, right| left.name().cmp(right.name()));
            for header in headers {
                let mut schema = header.schema().clone();
                let maximum = schema
                    .get("maxLength")
                    .and_then(Value::as_u64)
                    .unwrap_or(header.max_bytes() as u64)
                    .min(header.max_bytes() as u64);
                schema["maxLength"] = json!(maximum);
                let schema = embedded(
                    &schema,
                    &format!("{base}/headers/{}/schema", pointer_token(header.name())),
                    &mut components,
                )?;
                params.push(
                    json!({"name":header.name(), "in":"header", "required":header.is_required(),
                    "schema":schema, "style":"simple", "explode":false,
                    "x-apikit-single-value":true}),
                );
            }
            if let Some(header) = &contract.csrf_header {
                if let Some(parameter) = params.iter_mut().find(|parameter| {
                    parameter["in"] == "header" && parameter["name"] == header.as_str()
                }) {
                    parameter["required"] = json!(true);
                } else {
                    params.push(json!({"name":header, "in":"header", "required":true,
                        "schema":{"type":"string", "minLength":1, "maxLength":8192},
                        "x-apikit-single-value":true}));
                }
            }
            if !params.is_empty() {
                operation.insert("parameters".into(), json!(params));
            }
            if let Some(schema) = &contract.request_schema {
                let schema = embedded(
                    schema,
                    &format!("{base}/requestBody/content/application~1json/schema"),
                    &mut components,
                )?;
                operation.insert(
                    "requestBody".into(),
                    json!({"required":!contract.request_body_optional,"content":{"application/json":{"schema":schema}}}),
                );
            }
            if let Some(limits) = &contract.request_bytes {
                operation.insert(
                    "requestBody".into(),
                    json!({
                        "required": true, "content": {"application/octet-stream": limits.openapi()}
                    }),
                );
            }
            let mut responses = Map::new();
            responses.insert(
                endpoint.success.to_string(),
                json!({"description":"Declared success response"}),
            );
            if contract.redirect {
                responses
                    .get_mut(&endpoint.success.to_string())
                    .expect("success inserted")["headers"] = json!({"Location":{"description":"Configured redirect destination", "required":true,
                        "schema":{"type":"string", "minLength":1, "maxLength":8192}}});
            }
            let statuses: BTreeSet<_> = contract
                .responses
                .iter()
                .map(|r| r.status)
                .chain(contract.response_headers.keys().copied())
                .chain([endpoint.success])
                .collect();
            for status in statuses {
                let code = status.to_string();
                let response = responses.entry(code.clone()).or_insert_with(|| {
                    json!({"description": axum::http::StatusCode::from_u16(status).ok().and_then(|s| s.canonical_reason()).unwrap_or("Declared response")})
                });
                let mut content = Map::new();
                for (media, schema) in contract.response_schemas(status, endpoint.success) {
                    let prefix = format!(
                        "{base}/responses/{code}/content/{}/schema",
                        pointer_token(media)
                    );
                    content.insert(
                        media.into(),
                        json!({"schema":embedded(schema, &prefix, &mut components)?}),
                    );
                }
                if status == endpoint.success {
                    if let Some(limits) = &contract.response_bytes {
                        content.insert("application/octet-stream".into(), limits.openapi());
                    }
                }
                if !content.is_empty() {
                    response["content"] = Value::Object(content);
                }
                if let Some(headers) = contract.response_headers.get(&status) {
                    let existing = response
                        .as_object_mut()
                        .expect("response object")
                        .entry("headers")
                        .or_insert_with(|| json!({}));
                    for (name, schema) in headers {
                        let mut schema = schema.clone();
                        schema["maxLength"] = json!(schema
                            .get("maxLength")
                            .and_then(Value::as_u64)
                            .unwrap_or(8192));
                        let prefix = format!(
                            "{base}/responses/{code}/headers/{}/schema",
                            pointer_token(name)
                        );
                        existing[name] = json!({"required":true, "schema":embedded(&schema, &prefix, &mut components)?, "x-apikit-single-value":true});
                    }
                }
            }
            if contract.response_file {
                let file = json!({"*/*": {"schema": {"type": "string", "format": "binary"}}});
                responses["200"]["content"] = file.clone();
                // Headers may be declared for these.
                let part = responses.entry("206").or_insert_with(|| json!({}));
                part["description"] = json!("The part the request asks for");
                part["content"] = file;
                let same = responses.entry("304").or_insert_with(|| json!({}));
                same["description"] = json!("The copy the client has is current");
            }
            let generic_problem = if let Some(format) = &contract.errors {
                let media = format.content_type();
                let prefix = format!(
                    "{base}/responses/default/content/{}/schema",
                    pointer_token(media)
                );
                json!({
                    "description": "Other responses, and errors in the form of the application",
                    "content": {media: {
                        "schema": embedded(format.schema(), &prefix, &mut components)?}}
                })
            } else {
                json!({
                    "description":"Other responses; managed errors use application/problem+json",
                    "content":{"application/problem+json":{"schema":problem_schema()}}
                })
            };
            if contract.redirect {
                // A generic default also covers successful redirects. Pinned
                // SDK generators otherwise infer a Problem success body for
                // a bodyless303. Error ranges preserve complete error metadata
                // without inventing a JSON body or a successful200 operation.
                responses.insert("4XX".into(), generic_problem.clone());
                responses.insert("5XX".into(), generic_problem);
            } else {
                responses.insert("default".into(), generic_problem);
            }
            if contract.private_no_store {
                for response in responses.values_mut() {
                    let headers = response
                        .as_object_mut()
                        .expect("response object")
                        .entry("headers")
                        .or_insert_with(|| json!({}));
                    headers["Cache-Control"] = json!({"required":true,
                        "schema":{"type":"string", "const":"private, no-store"}});
                }
            }
            if let Some(policy) = &contract.deprecation {
                let headers = policy.headers()?.openapi();
                for response in responses.values_mut() {
                    let existing = response
                        .as_object_mut()
                        .expect("response object")
                        .entry("headers")
                        .or_insert_with(|| json!({}));
                    existing.as_object_mut().expect("header object").extend(
                        headers
                            .as_object()
                            .expect("deprecation header object")
                            .clone(),
                    );
                }
            }
            operation.insert("responses".into(), Value::Object(responses));
            paths
                .entry(endpoint.path)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("path object")
                .insert(method, Value::Object(operation));
        }
        // OpenAPI cannot describe calls over a connection. Without this member a
        // snapshot would stay unchanged while a connection contract breaks.
        #[cfg(all(feature = "operations", any(feature = "websocket", feature = "live")))]
        let operations = {
            use crate::operations::OperationTransport;
            let mut operations = Map::new();
            let mut contracts = self.operation_contracts();
            contracts.retain(|contract| {
                contract
                    .transports
                    .iter()
                    .any(|transport| !matches!(transport, OperationTransport::Http { .. }))
            });
            contracts.sort_by(|a, b| a.name.cmp(&b.name));
            for contract in contracts {
                let base = format!("/x-apikit-operations/{}", pointer_token(&contract.name));
                let mut entry = json!({
                    "access": contract.access, "read_only": contract.read_only,
                    "output": embedded(&contract.output, &format!("{base}/output"), &mut components)?,
                });
                if let Some(lane) = &contract.in_order {
                    entry["in_order"] = json!(lane);
                }
                if let Some(input) = &contract.input {
                    entry["input"] = embedded(input, &format!("{base}/input"), &mut components)?;
                }
                if let Some(events) = &contract.events {
                    entry["events"] = embedded(events, &format!("{base}/events"), &mut components)?;
                }
                operations.insert(contract.name, entry);
            }
            operations
        };
        #[allow(unused_mut)]
        let mut document = json!({"openapi":"3.1.0", "info":{"title":self.name(),"version":self.api_version()},
            "paths":paths, "components":{"schemas":components,"securitySchemes":schemes},
            "x-apikit-contract-status":"registered_metadata_only"});
        #[cfg(all(feature = "operations", any(feature = "websocket", feature = "live")))]
        if !operations.is_empty() {
            document["x-apikit-operations"] = Value::Object(operations);
        }
        Ok(document)
    }
}

#[cfg(test)]
mod response_schema_tests {
    use super::*;

    #[test]
    fn borrowed_contract_validation_preserves_security_collisions_and_path_checks() {
        let mut first = Endpoint::new(
            crate::HttpMethod::Get,
            "/a/{id}",
            Access::Authenticated,
            200,
        );
        let mut second = Endpoint::new(crate::HttpMethod::Get, "/b", Access::Authenticated, 200);
        let oidc = |url: &str| {
            Some(SecurityScheme::OpenIdConnect {
                discovery_url: url.into(),
            })
        };
        first.contract.security = oidc("https://one.example/discovery");
        second.contract.security = oidc("https://two.example/discovery");
        assert!(check_contracts([&first, &second], None).is_err());
        second.contract.security = first.contract.security.clone();
        assert!(check_contracts([&first, &second], None).is_ok());
        first.contract.security = Some(SecurityScheme::ApiKeyHeader {
            name: "X-Key".into(),
        });
        second.contract.security = Some(SecurityScheme::ApiKeyHeader {
            name: "x-key".into(),
        });
        first
            .contract
            .path_parameters
            .insert("id".into(), json!({"type":"string"}));
        assert!(check_contracts([&first, &second], None).is_ok());
        second.contract.path_parameters = first.contract.path_parameters.clone();
        assert!(check_contracts([&first, &second], None).is_err());
    }

    #[test]
    fn problem_schemas_share_by_status_and_keep_the_serialized_contract() {
        let first = Contract::default().problem(400).problem(599);
        let second = Contract::default().problem(400).problem(599);
        for index in 0..2 {
            assert!(Arc::ptr_eq(
                &first.responses[index].schema,
                &second.responses[index].schema,
            ));
            let response = &first.responses[index];
            let mut expected = problem_schema();
            expected["properties"]["status"]["const"] = json!(response.status);
            assert_eq!(
                first.response_schemas(response.status, 200),
                vec![("application/problem+json", &expected)]
            );
            assert_eq!(
                serde_json::to_value(response).unwrap(),
                json!({"status": response.status,
                    "content_type": "application/problem+json", "schema": expected})
            );
        }
        assert!(!Arc::ptr_eq(
            &first.responses[0].schema,
            &first.responses[1].schema,
        ));
    }

    #[test]
    fn problem_schema_copy_on_write_keeps_existing_and_future_contracts_isolated() {
        let original = Contract::default().problem(403);
        let mut customized = original.clone();
        assert!(Arc::ptr_eq(
            &original.responses[0].schema,
            &customized.responses[0].schema,
        ));
        Arc::make_mut(&mut customized.responses[0].schema)["properties"]["code"]["const"] =
            json!("application_specific");
        let later = Contract::default().problem(403);
        assert!(Arc::ptr_eq(
            &original.responses[0].schema,
            &later.responses[0].schema,
        ));
        assert!(!Arc::ptr_eq(
            &original.responses[0].schema,
            &customized.responses[0].schema,
        ));
        assert!(later.responses[0].schema["properties"]["code"]
            .get("const")
            .is_none());
        assert_eq!(
            customized.responses[0].schema["properties"]["code"]["const"],
            "application_specific"
        );
    }

    #[test]
    fn custom_response_schemas_remain_independent_and_support_scalar_schemas() {
        for schema in [json!(true), json!({"type":"string", "maxLength":5})] {
            let original = Contract::default().response(200, "application/json", schema.clone());
            let independent = Contract::default().response(200, "application/json", schema.clone());
            assert!(!Arc::ptr_eq(
                &original.responses[0].schema,
                &independent.responses[0].schema,
            ));
            let mut customized = original.clone();
            *Arc::make_mut(&mut customized.responses[0].schema) = json!(false);
            assert_eq!(original.responses[0].schema.as_ref(), &schema);
            assert_eq!(independent.responses[0].schema.as_ref(), &schema);
            assert_eq!(customized.responses[0].schema.as_ref(), &json!(false));
        }
    }

    #[test]
    fn invalid_problem_statuses_still_fail_contract_validation() {
        for status in [0, 199, 204, 205, 304, 600, 999, u16::MAX] {
            let endpoint = Endpoint::new(crate::HttpMethod::Get, "/invalid", Access::Public, 200)
                .contract(Contract::default().problem(status));
            assert!(check_contracts([&endpoint], None).is_err());
        }
    }
}

#[cfg(test)]
mod document_budget_tests {
    use super::document_within_budget;
    use serde_json::{json, Value};

    #[test]
    fn document_depth_and_node_boundaries_remain_inclusive() {
        for object_layers in [false, true] {
            for leaf in [Value::Null, json!([]), json!({})] {
                let mut value = leaf;
                for _ in 0..64 {
                    value = if object_layers {
                        json!({"x": value})
                    } else {
                        json!([value])
                    };
                }
                assert!(document_within_budget(&value, usize::MAX));
                assert!(!document_within_budget(&json!([value]), usize::MAX));
            }
        }
        // The root counts as one node, independently of a container's width.
        assert!(document_within_budget(
            &json!(vec![Value::Null; 16_383]),
            usize::MAX
        ));
        assert!(!document_within_budget(
            &json!(vec![Value::Null; 16_384]),
            usize::MAX
        ));
    }

    #[test]
    fn document_byte_budget_counts_sibling_keys_strings_and_scalars() {
        let value = json!({"a": [true, "xy"], "bbbb": null});
        // Five key bytes, two string bytes and two 32-byte scalar charges.
        assert!(!document_within_budget(&value, 70));
        assert!(document_within_budget(&value, 71));
        assert!(!document_within_budget(&Value::Null, 31));
        assert!(document_within_budget(&Value::Null, 32));
        assert!(document_within_budget(&json!({}), 0));
        assert!(document_within_budget(&json!([]), 0));
        assert!(document_within_budget(&json!(""), 0));
    }
}
