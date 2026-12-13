//! Verified identity boundary and optional credential verification adapters.
//!
//! An authenticator is trusted application code. It must verify credentials
//! before constructing a principal; HTTP identity/tenant headers are never
//! evidence. The runtime discards pre-existing principal extensions and installs
//! only the result of the configured authenticator on a protected route.

pub use apikit_core::identity::*;
use apikit_core::{OperationContext, OperationError};
use async_trait::async_trait;
use axum::{
    extract::FromRequestParts,
    http::{header, request::Parts, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};

use crate::{ApiError, AppError, SecurityScheme, TraceContext};

#[cfg(feature = "auth-api-key")]
pub mod api_key;
#[cfg(feature = "auth-jwt")]
pub mod jwt;
#[cfg(feature = "auth-oidc")]
pub mod oidc;

/// Managed protected-handler inputs from the current HTTP dispatch.
///
/// This is only an extractor for extensions already installed by APIKit.
/// It does not authenticate credentials, load a session, query a resource,
/// infer permissions, or create a new deadline or cancellation token. The
/// route must explicitly require a verified principal. Missing extensions
/// indicate a handler/route configuration error and fail closed with the
/// existing safe internal error. Native individual extensions remain available.
pub struct AuthenticatedRequest {
    pub principal: PrincipalContext,
    pub operation: OperationContext,
    pub trace: TraceContext,
}

impl<S: Send + Sync> FromRequestParts<S> for AuthenticatedRequest {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            principal: parts
                .extensions
                .get::<PrincipalContext>()
                .cloned()
                .ok_or_else(ApiError::internal)?,
            operation: parts
                .extensions
                .get::<OperationContext>()
                .cloned()
                .ok_or_else(ApiError::internal)?,
            trace: parts
                .extensions
                .get::<TraceContext>()
                .cloned()
                .ok_or_else(ApiError::internal)?,
        })
    }
}

/// Recheck the installed verified principal before deferred access or response
/// reuse. Public and legacy paths have no principal to refresh or synthesize.
#[cfg(feature = "traffic")]
pub(crate) fn check_principal(principal: Option<&PrincipalContext>) -> crate::ApiResult<()> {
    if let Some(principal) = principal {
        principal
            .check_validity()
            .map_err(|_| ApiError::from(AuthorizationError::Expired))?;
    }
    Ok(())
}

/// Safe categories only: provider errors, tokens, claims and key identifiers
/// must never become diagnostic strings or public problem details.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthenticationError {
    #[error("authentication required")]
    MissingCredentials,
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("authentication service unavailable")]
    Unavailable,
    #[error("invalid authentication configuration")]
    InvalidConfiguration,
    #[error(transparent)]
    Operation(#[from] OperationError),
}

impl From<crate::secrets::SecretError> for AuthenticationError {
    fn from(error: crate::secrets::SecretError) -> Self {
        match error {
            crate::secrets::SecretError::Operation(operation) => Self::Operation(operation),
            _ => Self::Unavailable,
        }
    }
}

impl From<AuthenticationError> for ApiError {
    fn from(error: AuthenticationError) -> Self {
        match error {
            AuthenticationError::MissingCredentials | AuthenticationError::InvalidCredentials => {
                Self::new(
                    StatusCode::UNAUTHORIZED,
                    "authentication_required",
                    "Valid authentication credentials are required.",
                )
            }
            AuthenticationError::Unavailable => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "authentication_unavailable",
                "Authentication is temporarily unavailable.",
            ),
            AuthenticationError::InvalidConfiguration => Self::internal(),
            AuthenticationError::Operation(OperationError::Cancelled) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "request_cancelled",
                "Request was cancelled.",
            ),
            AuthenticationError::Operation(OperationError::Deadline) => Self::new(
                StatusCode::GATEWAY_TIMEOUT,
                "authentication_deadline_exceeded",
                "Authentication deadline exceeded.",
            ),
        }
    }
}

impl From<AuthorizationError> for ApiError {
    fn from(error: AuthorizationError) -> Self {
        match error {
            AuthorizationError::Unauthenticated | AuthorizationError::Expired => {
                AuthenticationError::InvalidCredentials.into()
            }
            _ => Self::new(StatusCode::FORBIDDEN, "forbidden", "Access is denied."),
        }
    }
}

impl AuthenticationError {
    /// Add a static HTTP authentication challenge without echoing credential data.
    pub fn into_response(self, scheme: &SecurityScheme) -> Response {
        let mut response = ApiError::from(self).into_response();
        if response.status() == StatusCode::UNAUTHORIZED {
            let challenge = match scheme {
                SecurityScheme::ApiKeyHeader { .. } => "ApiKey",
                _ => "Bearer",
            };
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static(challenge),
            );
        }
        response
    }
}

/// Opt-in credential verifier. I/O is request-owned and consumes the original
/// absolute deadline/cancellation through `context`; do not spawn detached work.
///
/// The runtime calls this only for protected endpoints. Implementations must
/// reject missing, malformed and ambiguous credentials, verify the configured
/// issuer/audience and credential lifetime, and never build identity from
/// unverified HTTP headers. A successful result is a trust assertion by this
/// implementation, not a cryptographic property supplied by the Rust type.
#[async_trait]
pub trait Authenticator: Send + Sync + 'static {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError>;

    /// Must describe the actual credential transport this verifier accepts.
    fn security_scheme(&self) -> SecurityScheme;

    /// Synchronous configuration validation. No I/O during `Api::check()`.
    fn check(&self) -> Result<(), AppError> {
        Ok(())
    }
}

/// Extract a single bounded bearer credential, without interpreting any claims.
/// Repeated headers, combined credentials, non-ASCII values and whitespace in
/// the token are rejected. The caller must still perform cryptographic checks.
pub fn bearer_token(headers: &HeaderMap) -> Result<&str, AuthenticationError> {
    let value = single_header(headers, &header::AUTHORIZATION, 16 * 1024)?;
    let (scheme, token) = value
        .split_once(' ')
        .ok_or(AuthenticationError::InvalidCredentials)?;
    if !scheme.eq_ignore_ascii_case("Bearer")
        || token.is_empty()
        || !token.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
        })
    {
        return Err(AuthenticationError::InvalidCredentials);
    }
    Ok(token)
}

pub(crate) fn single_header<'a>(
    headers: &'a HeaderMap,
    name: &HeaderName,
    max_bytes: usize,
) -> Result<&'a str, AuthenticationError> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .ok_or(AuthenticationError::MissingCredentials)?;
    if values.next().is_some() || value.as_bytes().len() > max_bytes {
        return Err(AuthenticationError::InvalidCredentials);
    }
    value
        .to_str()
        .map_err(|_| AuthenticationError::InvalidCredentials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_credentials_are_unambiguous_and_bounded() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            bearer_token(&headers),
            Err(AuthenticationError::MissingCredentials)
        );
        for value in [
            "Basic abc",
            "Bearer",
            "Bearer ",
            "Bearer  abc",
            "Bearer a,b",
            "Bearer a b",
            "Bearer abc\t",
        ] {
            headers.insert(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            assert_eq!(
                bearer_token(&headers),
                Err(AuthenticationError::InvalidCredentials)
            );
        }
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bEaReR abc.def.ghi"),
        );
        assert_eq!(bearer_token(&headers).unwrap(), "abc.def.ghi");
        headers.append(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer another"),
        );
        assert_eq!(
            bearer_token(&headers),
            Err(AuthenticationError::InvalidCredentials)
        );
        headers.clear();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", "a".repeat(16 * 1024))).unwrap(),
        );
        assert_eq!(
            bearer_token(&headers),
            Err(AuthenticationError::InvalidCredentials)
        );
    }
}
