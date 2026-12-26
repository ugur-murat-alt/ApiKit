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
use std::{any::Any, sync::Arc, time::Duration};

use crate::{ApiError, AppError, SecurityScheme, TraceContext};

#[cfg(feature = "auth-api-key")]
pub mod api_key;
#[cfg(feature = "auth-jwt")]
pub mod jwt;
#[cfg(feature = "auth-oidc")]
pub mod oidc;
#[cfg(feature = "auth-oidc-client")]
pub mod oidc_client;

/// Managed protected-handler inputs from the current HTTP dispatch.
///
/// This is only an extractor for extensions already installed by APIKit.
/// It does not authenticate credentials, load a session, query a resource,
/// infer permissions, or create a new deadline or cancellation token. The
/// route must explicitly require a verified principal. Missing extensions
/// indicate a handler/route configuration error and fail closed with the
/// existing safe internal error. Individual views remain available through FromScope.
/// Endpoint macros reject public access and declare this requirement for offline
/// validation. Custom builder handlers can declare it with
/// `Contract::requires_verified_principal()`; arbitrary Axum extractor types
/// cannot be inspected by the raw route builder.
pub struct AuthenticatedRequest {
    pub principal: PrincipalContext,
    pub operation: OperationContext,
    pub trace: TraceContext,
}

/// A verified identity plus optional request-only application context. Session
/// identifiers and CSRF material belong here, never in the durable/auditable
/// `PrincipalContext`. No context allocation occurs until `with_context` is used.
pub struct VerifiedAuthentication {
    principal: PrincipalContext,
    context: Option<VerifiedContext>,
}

impl VerifiedAuthentication {
    pub fn new(principal: PrincipalContext) -> Self {
        Self {
            principal,
            context: None,
        }
    }

    pub fn with_context<T: Send + Sync + 'static>(mut self, context: T) -> Self {
        self.context = Some(VerifiedContext(Arc::new(context)));
        self
    }

    pub(crate) fn into_parts(self) -> (PrincipalContext, Option<VerifiedContext>) {
        (self.principal, self.context)
    }
}

// One sealed request extension prevents application payloads from replacing the
// principal, deadline, cancellation, tracing or any unrelated Axum extension.
#[derive(Clone)]
pub(crate) struct VerifiedContext(Arc<dyn Any + Send + Sync>);

/// Extract one application context supplied by the successful authenticator for
/// this request. Missing/wrong types fail closed. Raw route builders should also
/// declare `Contract::requires_authenticated_context()` for offline diagnostics.
pub struct AuthenticatedContext<T: Send + Sync + 'static>(pub Arc<T>);

impl<S: Send + Sync, T: Send + Sync + 'static> FromRequestParts<S> for AuthenticatedContext<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let context = parts
            .extensions
            .get::<VerifiedContext>()
            .ok_or_else(ApiError::internal)?;
        context
            .0
            .clone()
            .downcast::<T>()
            .map(Self)
            .map_err(|_| ApiError::internal())
    }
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
            operation: crate::FromScope::<OperationContext>::from_extensions(&parts.extensions)
                .ok_or_else(ApiError::internal)?,
            trace: crate::FromScope::<TraceContext>::from_extensions(&parts.extensions)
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

/// Why an authenticator turns a caller away although nothing says that the
/// credential is wrong: too many attempts, an account that is locked, a sign-in
/// that is not allowed from here.
///
/// Clients see the code and the detail. Both are fixed texts, so nothing about
/// the caller can get into them, but the choice itself may tell something: a
/// reason only existing accounts can have says that the account exists. Give such
/// a reason after the credential has been verified; before that, one that depends
/// on the address and not on the name, or [`AuthenticationError::InvalidCredentials`].
///
/// ```
/// # use apikit_rs::auth::{AuthenticationError, AuthenticationRefusal};
/// # use std::time::Duration;
/// # fn check(attempts: u32, locked: bool, left: Duration) -> Result<(), AuthenticationError> {
/// if attempts > 5 {
///     return Err(AuthenticationError::too_many_attempts(left));
/// }
/// if locked {
///     return Err(AuthenticationRefusal::new("account_locked", "Ask your administrator.").into());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthenticationRefusal {
    code: &'static str,
    detail: &'static str,
    retry_after: Option<Duration>,
}

impl AuthenticationRefusal {
    /// Answered with status 403.
    pub const fn new(code: &'static str, detail: &'static str) -> Self {
        Self {
            code,
            detail,
            retry_after: None,
        }
    }

    /// The same credential may be accepted after this time. Answered with status
    /// 429 and the time.
    pub const fn retry_after(mut self, wait: Duration) -> Self {
        self.retry_after = Some(wait);
        self
    }
}

impl From<AuthenticationRefusal> for AuthenticationError {
    fn from(refusal: AuthenticationRefusal) -> Self {
        Self::Refused(refusal)
    }
}

/// For `Authenticator::authenticate_request`, which returns an [`ApiError`].
impl From<AuthenticationRefusal> for ApiError {
    fn from(refusal: AuthenticationRefusal) -> Self {
        let AuthenticationRefusal {
            code,
            detail,
            retry_after,
        } = refusal;
        let error = match retry_after {
            Some(wait) => {
                Self::new(StatusCode::TOO_MANY_REQUESTS, code, detail).with_retry_after(wait)
            }
            None => Self::new(StatusCode::FORBIDDEN, code, detail),
        };
        error.refused(refusal)
    }
}

#[cfg(all(feature = "websocket", feature = "operations"))]
impl From<AuthenticationRefusal> for crate::realtime::ConnectionError {
    fn from(refusal: AuthenticationRefusal) -> Self {
        Self::Refused {
            code: refusal.code,
            retry_after: refusal.retry_after,
        }
    }
}

/// Safe categories only: provider errors, tokens, claims and key identifiers
/// must never become diagnostic strings or public problem details.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AuthenticationError {
    #[error("authentication required")]
    MissingCredentials,
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("authentication service unavailable")]
    Unavailable,
    #[error("invalid authentication configuration")]
    InvalidConfiguration,
    /// The one category whose reason the client is told.
    #[error("authentication refused")]
    Refused(AuthenticationRefusal),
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
            AuthenticationError::Refused(refusal) => refusal.into(),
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
    /// Refuse to look at a credential for `wait`, with a text that says nothing
    /// about whether it would have been right.
    pub const fn too_many_attempts(wait: Duration) -> Self {
        Self::Refused(
            AuthenticationRefusal::new(
                "too_many_attempts",
                "Too many attempts to sign in. Try again later.",
            )
            .retry_after(wait),
        )
    }

    // The principal-only trait entry point has categorical errors. Keep this
    // private: arbitrary HTTP/domain errors are not authentication evidence.
    fn from_request_error(error: ApiError) -> Self {
        if let Some(refusal) = error.refusal() {
            return Self::Refused(refusal);
        }
        match (error.status(), error.code()) {
            (StatusCode::SERVICE_UNAVAILABLE, "request_cancelled") => {
                Self::Operation(OperationError::Cancelled)
            }
            (StatusCode::SERVICE_UNAVAILABLE, "request_deadline_exceeded")
            | (StatusCode::GATEWAY_TIMEOUT, "authentication_deadline_exceeded") => {
                Self::Operation(OperationError::Deadline)
            }
            (StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED, _) => Self::InvalidCredentials,
            (StatusCode::INTERNAL_SERVER_ERROR, _) => Self::InvalidConfiguration,
            _ => Self::Unavailable,
        }
    }

    /// Add a static HTTP authentication challenge without echoing credential data.
    pub fn into_response(self, scheme: &SecurityScheme) -> Response {
        let mut response = ApiError::from(self).into_response();
        if response.status() == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, authentication_challenge(scheme));
        }
        response
    }
}

pub(crate) fn authentication_challenge(scheme: &SecurityScheme) -> HeaderValue {
    HeaderValue::from_static(match scheme {
        SecurityScheme::ApiKeyHeader { .. } => "ApiKey",
        SecurityScheme::Cookie { .. } => "Session",
        _ => "Bearer",
    })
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
    /// Verify credentials through the ordinary principal-only entry point.
    /// Context-producing adapters may implement only `authenticate_request`:
    /// this default forwards the original inputs once and keeps safe error
    /// categories. Without that explicit capability/override it fails closed.
    /// An `AuthenticationRefusal` stays one with its reason and time.
    /// HTTP 400/401 become invalid credentials, 500 becomes invalid configuration;
    /// the managed cancellation/deadline codes retain their operation category.
    /// Other failures become unavailable. The combined HTTP hook is unchanged.
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        if !self.provides_request_context() {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        self.authenticate_request(headers, None, context)
            .await
            .map(|verified| verified.principal)
            .map_err(AuthenticationError::from_request_error)
    }

    /// Opt in to one combined verification that also supplies request-only
    /// application context. Ordinary adapters retain their existing call path.
    fn provides_request_context(&self) -> bool {
        false
    }

    /// Verify credentials and, when declared, session-bound CSRF in one owned
    /// operation, then attach application context to this request only. The
    /// runtime checks capability during configuration, validates CSRF header
    /// shape after successful authentication and installs the payload only after
    /// all authorization checks pass. Verify credentials before CSRF so missing
    /// or invalid sessions retain their authentication error.
    async fn authenticate_request(
        &self,
        _headers: &HeaderMap,
        _csrf_header: Option<&str>,
        _context: &OperationContext,
    ) -> crate::ApiResult<VerifiedAuthentication> {
        Err(ApiError::internal())
    }

    /// Whether this adapter implements session-bound CSRF verification. Merely
    /// documenting a header or enabling CORS never establishes this capability.
    fn supports_csrf(&self) -> bool {
        false
    }

    /// Authenticate and verify an explicitly declared CSRF requirement in one
    /// adapter operation. The caller supplies the original request budget and
    /// rejects absent/repeated/oversized headers after successful authentication.
    /// Implementations verify credentials first, then the token's session
    /// binding and trusted browser origin before returning
    /// a principal. This path is never used for ordinary bearer/API-key routes.
    /// The default forwards to the combined hook only when both context and
    /// CSRF capabilities are explicit; it retains the hook's exact API error.
    async fn authenticate_with_csrf(
        &self,
        headers: &HeaderMap,
        csrf_header: &str,
        context: &OperationContext,
    ) -> crate::ApiResult<PrincipalContext> {
        if !self.provides_request_context() || !self.supports_csrf() {
            return Err(ApiError::internal());
        }
        self.authenticate_request(headers, Some(csrf_header), context)
            .await
            .map(|verified| verified.principal)
    }

    /// Must describe the actual credential transport this verifier accepts.
    fn security_scheme(&self) -> SecurityScheme;

    /// Synchronous configuration validation. No I/O during `Api::check()`.
    fn check(&self) -> Result<(), AppError> {
        Ok(())
    }

    /// Whether requests can succeed with the credentials configured right now.
    /// `doctor` asks after startup, so this may read a secret provider; serving
    /// never calls it. The default knows of nothing to check.
    async fn check_credentials(&self, _context: &OperationContext) -> Result<(), CredentialDefect> {
        Ok(())
    }
}

/// A configured credential no request can succeed with.
///
/// It is printed. `subject` says which credential is meant, for example its
/// position and header, never a value, its length or a secret reference.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{subject}: {reason}")]
pub struct CredentialDefect {
    pub subject: String,
    pub reason: &'static str,
    /// The value could not be read here, so nothing is known about it. This
    /// environment may simply not hold it.
    pub unavailable: bool,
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
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;

    fn operation() -> OperationContext {
        OperationContext::new(
            Instant::now() + Duration::from_secs(60),
            CancellationToken::new(),
        )
    }

    struct MissingHook(bool);

    #[async_trait]
    impl Authenticator for MissingHook {
        fn provides_request_context(&self) -> bool {
            self.0
        }
        fn supports_csrf(&self) -> bool {
            true
        }
        fn security_scheme(&self) -> SecurityScheme {
            SecurityScheme::Bearer
        }
    }

    #[tokio::test]
    async fn missing_combined_hook_never_authenticates_or_recurses() {
        for context_enabled in [false, true] {
            let verifier = MissingHook(context_enabled);
            let context = operation();
            assert_eq!(
                verifier
                    .authenticate(&HeaderMap::new(), &context)
                    .await
                    .unwrap_err(),
                AuthenticationError::InvalidConfiguration,
            );
            let error = verifier
                .authenticate_with_csrf(&HeaderMap::new(), "x-csrf", &context)
                .await
                .unwrap_err();
            assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(error.code(), "internal_error");
        }
    }

    struct ContextOnly {
        enabled: bool,
        csrf: bool,
        context: OperationContext,
        calls: AtomicUsize,
        failure: Option<(StatusCode, &'static str)>,
    }

    impl ContextOnly {
        fn new() -> Self {
            Self {
                enabled: true,
                csrf: true,
                context: operation(),
                calls: AtomicUsize::new(0),
                failure: None,
            }
        }
    }

    #[async_trait]
    impl Authenticator for ContextOnly {
        fn provides_request_context(&self) -> bool {
            self.enabled
        }
        fn supports_csrf(&self) -> bool {
            self.csrf
        }
        fn security_scheme(&self) -> SecurityScheme {
            SecurityScheme::Cookie {
                name: "__Host-test".into(),
            }
        }
        async fn authenticate_request(
            &self,
            headers: &HeaderMap,
            csrf: Option<&str>,
            context: &OperationContext,
        ) -> crate::ApiResult<VerifiedAuthentication> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            // Default forwarding must not clone/replace the caller's operation
            // or restart its clock, even when invoked directly outside HTTP.
            assert!(std::ptr::eq(context, &self.context));
            context
                .run(async {
                    if let Some((status, code)) = self.failure {
                        return Err(ApiError::new(status, code, "Controlled fixture failure."));
                    }
                    if headers.get(header::COOKIE)
                        != Some(&HeaderValue::from_static("fixture=accepted"))
                    {
                        return Err(AuthenticationError::InvalidCredentials.into());
                    }
                    if csrf.is_some_and(|name| {
                        name != "x-csrf"
                            || headers.get(name) != Some(&HeaderValue::from_static("proof"))
                    }) {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            "csrf_rejected",
                            "Fixture CSRF rejected.",
                        ));
                    }
                    let principal = PrincipalContext::from_verified(
                        PrincipalId::new(
                            IssuerId::new("https://issuer.test").unwrap(),
                            SubjectId::new("fixture").unwrap(),
                        ),
                        None,
                        [],
                        [],
                        AuthenticationMethod::Custom,
                        None,
                    )
                    .unwrap();
                    Ok(VerifiedAuthentication::new(principal).with_context("request-only"))
                })
                .await?
        }
    }

    #[tokio::test]
    async fn context_defaults_forward_once_and_keep_csrf_capability_and_errors() {
        let mut verifier = ContextOnly::new();
        let headers = HeaderMap::from_iter([
            (header::COOKIE, HeaderValue::from_static("fixture=accepted")),
            (
                HeaderName::from_static("x-csrf"),
                HeaderValue::from_static("proof"),
            ),
        ]);
        assert_eq!(
            verifier
                .authenticate(&headers, &verifier.context)
                .await
                .unwrap()
                .subject()
                .as_str(),
            "fixture"
        );
        assert_eq!(
            verifier
                .authenticate_with_csrf(&headers, "x-csrf", &verifier.context)
                .await
                .unwrap()
                .subject()
                .as_str(),
            "fixture"
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            verifier
                .authenticate(&HeaderMap::new(), &verifier.context)
                .await
                .unwrap_err(),
            AuthenticationError::InvalidCredentials
        );
        let response = verifier
            .authenticate_with_csrf(&headers, "x-wrong", &verifier.context)
            .await
            .unwrap_err()
            .into_response();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(problem["code"], "csrf_rejected");
        assert_eq!(problem["detail"], "Fixture CSRF rejected.");
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 4);

        verifier.csrf = false;
        assert_eq!(
            verifier
                .authenticate_with_csrf(&headers, "x-csrf", &verifier.context)
                .await
                .unwrap_err()
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        verifier.enabled = false;
        verifier.csrf = true;
        assert_eq!(
            verifier
                .authenticate(&headers, &verifier.context)
                .await
                .unwrap_err(),
            AuthenticationError::InvalidConfiguration
        );
        assert_eq!(
            verifier
                .authenticate_with_csrf(&headers, "x-csrf", &verifier.context)
                .await
                .unwrap_err()
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            verifier.calls.load(Ordering::SeqCst),
            4,
            "disabled capabilities must never invoke the combined verifier"
        );
    }

    #[tokio::test]
    async fn principal_default_keeps_safe_error_categories_and_original_budget() {
        for (status, code, expected) in [
            (
                StatusCode::BAD_REQUEST,
                "identity_rejected",
                AuthenticationError::InvalidCredentials,
            ),
            (
                StatusCode::UNAUTHORIZED,
                "identity_rejected",
                AuthenticationError::InvalidCredentials,
            ),
            (
                StatusCode::FORBIDDEN,
                "identity_rejected",
                AuthenticationError::Unavailable,
            ),
            (
                StatusCode::NOT_FOUND,
                "identity_rejected",
                AuthenticationError::Unavailable,
            ),
            (
                StatusCode::CONFLICT,
                "identity_rejected",
                AuthenticationError::Unavailable,
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "identity_rejected",
                AuthenticationError::InvalidConfiguration,
            ),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "outcome_unknown",
                AuthenticationError::Unavailable,
            ),
            (
                StatusCode::GATEWAY_TIMEOUT,
                "authentication_deadline_exceeded",
                AuthenticationError::Operation(OperationError::Deadline),
            ),
            (
                StatusCode::BAD_REQUEST,
                "request_cancelled",
                AuthenticationError::InvalidCredentials,
            ),
        ] {
            let mut verifier = ContextOnly::new();
            verifier.failure = Some((status, code));
            assert_eq!(
                verifier
                    .authenticate(&HeaderMap::new(), &verifier.context)
                    .await
                    .unwrap_err(),
                expected
            );
        }
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        for (context, expected, code) in [
            (
                OperationContext::new(Instant::now() + Duration::from_secs(60), cancelled),
                OperationError::Cancelled,
                "request_cancelled",
            ),
            (
                OperationContext::new(Instant::now(), CancellationToken::new()),
                OperationError::Deadline,
                "request_deadline_exceeded",
            ),
        ] {
            let mut verifier = ContextOnly::new();
            verifier.context = context;
            assert_eq!(
                verifier
                    .authenticate(&HeaderMap::new(), &verifier.context)
                    .await
                    .unwrap_err(),
                AuthenticationError::Operation(expected)
            );
            let error = verifier
                .authenticate_with_csrf(&HeaderMap::new(), "x-csrf", &verifier.context)
                .await
                .unwrap_err();
            assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(error.code(), code);
        }
    }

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
