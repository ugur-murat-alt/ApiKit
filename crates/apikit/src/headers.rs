//! Typed, single-value request headers registered on the existing route inventory.
use crate::{ApiError, ApiResult, AppError};
use axum::{
    extract::{FromRequestParts, Request},
    http::{request::Parts, HeaderMap, HeaderName, StatusCode},
};
use serde::Serialize;
use serde_json::Value;

/// An application-owned header value. Parsing must be bounded, synchronous and
/// free of side effects. The schema describes its HTTP string representation.
/// Authentication remains the responsibility of the configured authenticator.
pub trait HeaderSpec: Clone + Send + Sync + 'static {
    const NAME: &'static str;
    /// A header value is limited before application parsing; at most 8 KiB.
    const MAX_BYTES: usize = 8192;
    fn schema() -> Value;
    fn parse(value: &str) -> Result<Self, HeaderValueError>;
    /// Preserve an application's existing value-free HTTP error contract.
    fn rejection(reason: HeaderRejection) -> ApiError {
        match reason {
            HeaderRejection::Missing => missing(),
            HeaderRejection::Invalid => invalid(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderRejection {
    Missing,
    Invalid,
}

/// A deliberately value-free failure: header contents never become error text.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("request header value is invalid")]
pub struct HeaderValueError;

/// A required value. Use `Api::request_header::<H>` (or `#[endpoint]`) to
/// enforce it before cache/replay lookup as well as publish the OpenAPI contract.
#[derive(Clone)]
pub struct RequestHeader<H: HeaderSpec>(pub H);

/// Optional absence is accepted; a present invalid or repeated value is rejected.
#[derive(Clone)]
pub struct OptionalRequestHeader<H: HeaderSpec>(pub Option<H>);

#[derive(Clone)]
struct DecodedHeader<H: HeaderSpec>(Option<H>);

impl<S: Send + Sync, H: HeaderSpec> FromRequestParts<S> for RequestHeader<H> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> ApiResult<Self> {
        let value = match parts.extensions.remove::<DecodedHeader<H>>() {
            Some(value) => value.0,
            None => decode::<H>(&parts.headers, true)?,
        };
        value
            .map(Self)
            .ok_or_else(|| H::rejection(HeaderRejection::Missing))
    }
}

impl<S: Send + Sync, H: HeaderSpec> FromRequestParts<S> for OptionalRequestHeader<H> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> ApiResult<Self> {
        let value = match parts.extensions.remove::<DecodedHeader<H>>() {
            Some(value) => value.0,
            None => decode::<H>(&parts.headers, false)?,
        };
        Ok(Self(value))
    }
}

fn missing() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "missing_request_header",
        "A required request header is missing.",
    )
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_request_header",
        "A request header could not be accepted.",
    )
}

fn valid_name(name: &str) -> bool {
    let Ok(name) = HeaderName::from_bytes(name.as_bytes()) else {
        return false;
    };
    // OpenAPI ignores these media/auth parameters. Transport control is not an
    // application parameter; its existing HTTP validation must remain authoritative.
    !matches!(
        name.as_str(),
        "accept"
            | "authorization"
            | "proxy-authorization"
            | "content-type"
            | "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "trailer"
            | "te"
    )
}

fn decode<H: HeaderSpec>(headers: &HeaderMap, required: bool) -> ApiResult<Option<H>> {
    // Standalone extractors fail closed even when no API registration was used.
    if !valid_name(H::NAME) || !(1..=8192).contains(&H::MAX_BYTES) {
        return Err(ApiError::internal());
    }
    let name = HeaderName::from_bytes(H::NAME.as_bytes()).map_err(|_| ApiError::internal())?;
    let all = headers.get_all(name);
    let mut values = all.iter();
    let Some(value) = values.next() else {
        return if required {
            Err(H::rejection(HeaderRejection::Missing))
        } else {
            Ok(None)
        };
    };
    if values.next().is_some() || value.as_bytes().len() > H::MAX_BYTES {
        return Err(H::rejection(HeaderRejection::Invalid));
    }
    let value = value
        .to_str()
        .map_err(|_| H::rejection(HeaderRejection::Invalid))?;
    H::parse(value)
        .map(Some)
        .map_err(|_| H::rejection(HeaderRejection::Invalid))
}

/// Read-only metadata for one registered header, with no runtime value or parser.
#[derive(Clone, Debug, Serialize)]
pub struct HeaderContract {
    name: String,
    required: bool,
    schema: Value,
    max_bytes: usize,
}

impl HeaderContract {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn is_required(&self) -> bool {
        self.required
    }
    pub fn schema(&self) -> &Value {
        &self.schema
    }
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    fn check(&self) -> Result<(), AppError> {
        if !valid_name(&self.name)
            || !(1..=8192).contains(&self.max_bytes)
            || !crate::contract::schema_shape(&self.schema)
            || self.schema.get("type").and_then(Value::as_str) != Some("string")
        {
            return Err(AppError::Invalid(
                "invalid request header name, string schema or size limit".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct RegisteredHeader {
    pub contract: HeaderContract,
    decode: fn(&mut Request, bool) -> ApiResult<()>,
}

impl RegisteredHeader {
    pub fn new<H: HeaderSpec>(required: bool) -> Self {
        Self {
            contract: HeaderContract {
                name: H::NAME.to_ascii_lowercase(),
                required,
                schema: H::schema(),
                max_bytes: H::MAX_BYTES,
            },
            decode: |request, required| {
                let value = decode::<H>(request.headers(), required)?;
                request.extensions_mut().insert(DecodedHeader::<H>(value));
                Ok(())
            },
        }
    }

    pub fn check(&self) -> Result<(), AppError> {
        self.contract.check()
    }

    pub fn prepare(&self) -> HeaderValidator {
        HeaderValidator {
            required: self.contract.required,
            decode: self.decode,
        }
    }
}

/// Runtime retains only the parser and presence flag, not discovery schemas.
#[derive(Clone)]
pub(crate) struct HeaderValidator {
    required: bool,
    decode: fn(&mut Request, bool) -> ApiResult<()>,
}

impl HeaderValidator {
    pub fn validate(&self, request: &mut Request) -> ApiResult<()> {
        (self.decode)(request, self.required)
    }
}
