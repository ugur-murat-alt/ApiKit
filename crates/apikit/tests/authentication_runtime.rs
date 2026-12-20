//! HTTP-boundary regressions with deterministic test-only verifier doubles.
//! Real credential/signature checks are exercised in the adapter suites.
use apikit_rs::{
    auth::{bearer_token, AuthenticationError, Authenticator},
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Request, StatusCode},
        response::{IntoResponse, Response},
        Extension, Json,
    },
    core::{
        identity::{
            AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalContext,
            PrincipalId, ResourceContext, ResourceId, ResourceKind, Role, SubjectId, TenantId,
        },
        OperationContext,
    },
    Access, Api, ApiError, ApiResult, Authorizer, Config, Contract, Endpoint, HttpMethod,
    RequestCancellation, SecurityScheme,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, SystemTime},
};
use tower::ServiceExt;

fn principal(tenant: Option<&str>, permissions: &[&str], roles: &[&str]) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("https://issuer.example.test").unwrap(),
            SubjectId::new("verified-subject").unwrap(),
        ),
        tenant.map(|value| TenantId::new(value).unwrap()),
        roles.iter().map(|value| Role::new(*value).unwrap()),
        permissions
            .iter()
            .map(|value| Permission::new(*value).unwrap()),
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}

struct FixtureVerifier {
    principal: PrincipalContext,
    scheme: SecurityScheme,
    failure: Option<AuthenticationError>,
    pending: bool,
    cancel: Option<RequestCancellation>,
    calls: Arc<AtomicUsize>,
}

impl FixtureVerifier {
    fn new(principal: PrincipalContext) -> Self {
        Self {
            principal,
            scheme: SecurityScheme::Bearer,
            failure: None,
            pending: false,
            cancel: None,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl Authenticator for FixtureVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.pending {
            std::future::pending::<()>().await;
        }
        if let Some(error) = self.failure {
            return Err(error);
        }
        if bearer_token(headers)? != "fixture-token" {
            return Err(AuthenticationError::InvalidCredentials);
        }
        if let Some(cancellation) = &self.cancel {
            cancellation.cancel();
        }
        Ok(self.principal.clone())
    }

    fn security_scheme(&self) -> SecurityScheme {
        self.scheme.clone()
    }
}

fn endpoint(path: &str, access: Access) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, access, 200)
}

fn request(path: &str, authenticated: bool) -> Request<Body> {
    let mut builder = Request::builder().uri(path);
    if authenticated {
        builder = builder.header(header::AUTHORIZATION, "Bearer fixture-token");
    }
    builder.body(Body::empty()).unwrap()
}

async fn never_called() -> &'static str {
    panic!("a denied request reached the handler")
}

async fn assert_problem(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    assert!(response.headers().contains_key("x-request-id"));
    if status == StatusCode::UNAUTHORIZED {
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["status"], status.as_u16());
    assert!(body["request_id"].as_str().is_some());
    assert!(!body.to_string().contains("fixture-token"));
    body
}

#[tokio::test]
async fn verified_principal_replaces_incoming_context_and_ignores_identity_headers() {
    let verifier = FixtureVerifier::new(principal(Some("tenant-a"), &["records:read"], &[]));
    let running = Api::new("verified")
        .authenticator(verifier)
        .route(
            endpoint("/private", Access::Permission("records:read".into())),
            |Extension(principal): Extension<PrincipalContext>| async move {
                Json(json!({
                    "subject": principal.subject().as_str(),
                    "issuer": principal.issuer().as_str(),
                    "tenant": principal.tenant().unwrap().as_str(),
                }))
            },
        )
        .build()
        .await
        .unwrap();
    let mut input = request("/private", true);
    input
        .headers_mut()
        .insert("x-user-id", HeaderValue::from_static("spoofed"));
    input
        .headers_mut()
        .insert("x-tenant-id", HeaderValue::from_static("tenant-b"));
    input
        .extensions_mut()
        .insert(principal(Some("tenant-b"), &["admin"], &[]));
    let response = running.router().oneshot(input).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"subject":"verified-subject","issuer":"https://issuer.example.test","tenant":"tenant-a"}),
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn identity_headers_or_injected_principal_do_not_satisfy_authentication() {
    let running = Api::new("headers")
        .authenticator(FixtureVerifier::new(principal(Some("tenant-a"), &[], &[])))
        .route(endpoint("/private", Access::Authenticated), never_called)
        .build()
        .await
        .unwrap();
    let mut input = request("/private", false);
    input
        .headers_mut()
        .insert("x-user-id", HeaderValue::from_static("admin"));
    input
        .headers_mut()
        .insert("x-tenant-id", HeaderValue::from_static("tenant-a"));
    input
        .extensions_mut()
        .insert(principal(Some("tenant-a"), &[], &[]));
    assert_problem(
        running.router().oneshot(input).await.unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn public_routes_have_no_principal_and_do_not_attempt_authentication() {
    let verifier = FixtureVerifier::new(principal(None, &[], &[]));
    let calls = verifier.calls.clone();
    let running = Api::new("public")
        .authenticator(verifier)
        .route(
            endpoint("/public", Access::Public),
            |principal: Option<Extension<PrincipalContext>>| async move {
                assert!(principal.is_none());
                "public"
            },
        )
        .build()
        .await
        .unwrap();
    let mut input = request("/public", true);
    input.extensions_mut().insert(principal(None, &[], &[]));
    assert_eq!(
        running.router().oneshot(input).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn malformed_ambiguous_or_missing_credentials_are_401_not_authorization_success() {
    let running = Api::new("invalid")
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route(endpoint("/private", Access::Authenticated), || async {
            "private"
        })
        .build()
        .await
        .unwrap();
    for header in [
        None,
        Some("Basic fixture-token"),
        Some("Bearer unknown"),
        Some("Bearer fixture-token,other"),
        Some("Bearer  fixture-token"),
    ] {
        let mut input = request("/private", false);
        if let Some(header) = header {
            input
                .headers_mut()
                .insert(header::AUTHORIZATION, HeaderValue::from_static(header));
        }
        assert_problem(
            running.router().oneshot(input).await.unwrap(),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    let mut input = request("/private", true);
    input.headers_mut().append(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer fixture-token"),
    );
    assert_problem(
        running.router().oneshot(input).await.unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn verified_identity_still_requires_permission_role_and_exact_tenant() {
    for (identity, expected) in [
        (
            principal(Some("tenant-a"), &["records:read"], &["reader"]),
            StatusCode::OK,
        ),
        (
            principal(Some("tenant-b"), &["records:read"], &["reader"]),
            StatusCode::FORBIDDEN,
        ),
        (
            principal(None, &["records:read"], &["reader"]),
            StatusCode::FORBIDDEN,
        ),
        (
            principal(Some("tenant-a"), &[], &["reader"]),
            StatusCode::FORBIDDEN,
        ),
        (
            principal(Some("tenant-a"), &["records:read"], &[]),
            StatusCode::FORBIDDEN,
        ),
    ] {
        let running = Api::new("typed policy")
            .authenticator(FixtureVerifier::new(identity))
            .route_authorized(
                endpoint("/private", Access::Permission("records:read".into())),
                AuthorizationPolicy::authenticated()
                    .require_role(Role::new("reader").unwrap())
                    .tenant(TenantId::new("tenant-a").unwrap()),
                || async { "allowed" },
            )
            .build()
            .await
            .unwrap();
        let response = running
            .router()
            .oneshot(request("/private", true))
            .await
            .unwrap();
        if expected == StatusCode::OK {
            assert_eq!(response.status(), expected);
            drop(response);
        } else {
            assert_problem(response, expected).await;
        }
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn authoritative_resource_policy_prevents_cross_tenant_and_owner_reuse() {
    let running = Api::new("resource authorization")
        .authenticator(FixtureVerifier::new(principal(
            Some("tenant-a"),
            &["records:read"],
            &[],
        )))
        .route(
            endpoint("/record", Access::Permission("records:read".into())),
            |Extension(principal): Extension<PrincipalContext>| async move {
                // The test represents a row loaded by the application. Its
                // tenant is independent of both URL/header and caller claims.
                let record = ResourceContext::new(
                    ResourceKind::new("record").unwrap(),
                    ResourceId::new("row-1").unwrap(),
                )
                .tenant(TenantId::new("tenant-b").unwrap())
                .owner(principal.identity().clone());
                let result = AuthorizationPolicy::authenticated()
                    .resource_kind(ResourceKind::new("record").unwrap())
                    .same_tenant()
                    .owner_only()
                    .authorize(&principal, Some(&record));
                if result.is_err() {
                    return ApiError::new(StatusCode::FORBIDDEN, "forbidden", "Access is denied.")
                        .into_response();
                }
                "private record".into_response()
            },
        )
        .build()
        .await
        .unwrap();
    let mut input = request("/record", true);
    input
        .headers_mut()
        .insert("x-tenant-id", HeaderValue::from_static("tenant-b"));
    assert_problem(
        running.router().oneshot(input).await.unwrap(),
        StatusCode::FORBIDDEN,
    )
    .await;
    running.shutdown().await.unwrap();
}

struct ExistingAuthorizer(Arc<AtomicUsize>);

#[async_trait]
impl Authorizer for ExistingAuthorizer {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn legacy_authorizer_is_compatible_but_does_not_create_principals_or_bypass_verification() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = Api::new("legacy")
        .authorizer(ExistingAuthorizer(calls.clone()))
        .route(
            endpoint("/private", Access::Authenticated),
            |principal: Option<Extension<PrincipalContext>>| async move {
                assert!(principal.is_none());
                "legacy"
            },
        )
        .build()
        .await
        .unwrap();
    let mut input = request("/private", false);
    input.extensions_mut().insert(principal(None, &[], &[]));
    assert_eq!(
        running.router().oneshot(input).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    running.shutdown().await.unwrap();

    let running = Api::new("combined")
        .authorizer(ExistingAuthorizer(calls.clone()))
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route(endpoint("/private", Access::Authenticated), || async {
            "verified"
        })
        .route(
            endpoint("/permission", Access::Permission("admin".into())),
            never_called,
        )
        .build()
        .await
        .unwrap();
    assert_problem(
        running
            .router()
            .oneshot(request("/private", false))
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "invalid credentials must not reach the legacy grant"
    );
    assert_eq!(
        running
            .router()
            .oneshot(request("/private", true))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "verified path must retain the existing additional check"
    );
    assert_problem(
        running
            .router()
            .oneshot(request("/permission", true))
            .await
            .unwrap(),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "legacy grant cannot bypass the declared permission"
    );
    running.shutdown().await.unwrap();
}

struct PrincipalAuthorizer;

#[async_trait]
impl Authorizer for PrincipalAuthorizer {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Verified context required.",
        ))
    }

    async fn authorize_principal(
        &self,
        principal: &PrincipalContext,
        _: &HeaderMap,
        _: &Access,
    ) -> ApiResult<()> {
        if principal
            .tenant()
            .is_some_and(|tenant| tenant.as_str() == "tenant-a")
        {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Access is denied.",
            ))
        }
    }
}

#[tokio::test]
async fn additional_authorizer_uses_the_verified_context_and_can_still_deny() {
    for (tenant, expected) in [
        ("tenant-a", StatusCode::OK),
        ("tenant-b", StatusCode::FORBIDDEN),
    ] {
        let running = Api::new("principal authorizer")
            .authenticator(FixtureVerifier::new(principal(Some(tenant), &[], &[])))
            .authorizer(PrincipalAuthorizer)
            .route(endpoint("/private", Access::Authenticated), || async {
                "private"
            })
            .build()
            .await
            .unwrap();
        let mut input = request("/private", true);
        input
            .headers_mut()
            .insert("x-tenant-id", HeaderValue::from_static("tenant-a"));
        let response = running.router().oneshot(input).await.unwrap();
        assert_eq!(response.status(), expected);
        drop(response);
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn default_typed_policy_denies_a_verified_principal() {
    let running = Api::new("deny by default")
        .authenticator(FixtureVerifier::new(principal(
            Some("tenant-a"),
            &["admin"],
            &["admin"],
        )))
        .route_authorized(
            endpoint("/private", Access::Authenticated),
            AuthorizationPolicy::default(),
            never_called,
        )
        .build()
        .await
        .unwrap();
    assert_problem(
        running
            .router()
            .oneshot(request("/private", true))
            .await
            .unwrap(),
        StatusCode::FORBIDDEN,
    )
    .await;
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn provider_outage_or_expired_principal_never_reaches_handler() {
    let expired = PrincipalContext::from_verified(
        principal(None, &[], &[]).identity().clone(),
        None,
        [],
        [],
        AuthenticationMethod::Custom,
        Some(SystemTime::now() - Duration::from_secs(60)),
    )
    .unwrap();
    for (failure, identity, status) in [
        (
            Some(AuthenticationError::Unavailable),
            principal(None, &[], &[]),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (None, expired, StatusCode::UNAUTHORIZED),
    ] {
        let mut verifier = FixtureVerifier::new(identity);
        verifier.failure = failure;
        let running = Api::new("unavailable")
            .authenticator(verifier)
            .route(endpoint("/private", Access::Authenticated), never_called)
            .build()
            .await
            .unwrap();
        assert_problem(
            running
                .router()
                .oneshot(request("/private", true))
                .await
                .unwrap(),
            status,
        )
        .await;
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn verifier_cannot_renew_request_budget_or_admit_a_cancelled_ready_result() {
    let mut pending = FixtureVerifier::new(principal(None, &[], &[]));
    pending.pending = true;
    let cancellation = RequestCancellation::new();
    let mut cancel_ready = FixtureVerifier::new(principal(None, &[], &[]));
    cancel_ready.cancel = Some(cancellation.clone());
    for (verifier, parent) in [(pending, None), (cancel_ready, Some(cancellation))] {
        let running = Api::new("budget")
            .config(Config {
                request_timeout: Duration::from_millis(20),
                ..Config::default()
            })
            .authenticator(verifier)
            .route(endpoint("/private", Access::Authenticated), never_called)
            .build()
            .await
            .unwrap();
        let mut input = request("/private", true);
        if let Some(parent) = parent {
            input.extensions_mut().insert(parent);
        }
        let response =
            tokio::time::timeout(Duration::from_secs(2), running.router().oneshot(input))
                .await
                .unwrap()
                .unwrap();
        assert_problem(response, StatusCode::SERVICE_UNAVAILABLE).await;
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn head_uses_get_authentication_and_returns_a_bodyless_challenge() {
    let running = Api::new("head")
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route(endpoint("/private", Access::Authenticated), || async {
            "private"
        })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri("/private")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    assert!(to_bytes(response.into_body(), 4096)
        .await
        .unwrap()
        .is_empty());
    running.shutdown().await.unwrap();
}

#[test]
fn registration_rejects_policy_without_verified_identity_and_scheme_drift() {
    assert!(Api::new("no verifier")
        .authorizer(ExistingAuthorizer(Arc::new(AtomicUsize::new(0))))
        .route_authorized(
            endpoint("/private", Access::Authenticated),
            AuthorizationPolicy::authenticated(),
            || async { "private" }
        )
        .check()
        .is_err());
    assert!(Api::new("public policy")
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route_authorized(
            endpoint("/public", Access::Public),
            AuthorizationPolicy::authenticated(),
            || async { "public" }
        )
        .check()
        .is_err());
    assert!(Api::new("resource policy without resource loader")
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route_authorized(
            endpoint("/private", Access::Authenticated),
            AuthorizationPolicy::authenticated().same_tenant(),
            never_called
        )
        .check()
        .is_err());
    let wrong = endpoint("/private", Access::Authenticated).contract(Contract::default().security(
        SecurityScheme::ApiKeyHeader {
            name: "x-api-key".into(),
        },
    ));
    assert!(Api::new("mismatch")
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route(wrong, || async { "private" })
        .check()
        .is_err());
}

#[test]
fn openapi_derives_runtime_security_and_exports_principal_policy_without_tenant_identifiers() {
    let api = Api::new("metadata")
        .authenticator(FixtureVerifier::new(principal(None, &[], &[])))
        .route_authorized(
            endpoint("/private", Access::Permission("records:read".into())),
            AuthorizationPolicy::authenticated()
                .require_role(Role::new("reader").unwrap())
                .tenant(TenantId::new("private-tenant-identifier").unwrap()),
            || async { "private" },
        )
        .route(endpoint("/public", Access::Public), || async { "public" });
    let doc = api.openapi().unwrap();
    assert_eq!(
        doc["paths"]["/private"]["get"]["security"],
        json!([{"bearerAuth":[]} ])
    );
    assert_eq!(
        doc["paths"]["/private"]["get"]["x-apikit-verified-principal"],
        true
    );
    assert_eq!(
        doc["paths"]["/private"]["get"]["x-apikit-authorization"]["roles_all"],
        json!(["reader"])
    );
    assert_eq!(
        doc["paths"]["/private"]["get"]["x-apikit-authorization"]["fixed_tenant"],
        true
    );
    assert_eq!(doc["paths"]["/public"]["get"]["security"], json!([]));
    assert!(!doc.to_string().contains("private-tenant-identifier"));
    assert_eq!(
        api.endpoints()[0].contract.security,
        Some(SecurityScheme::Bearer)
    );
}

#[test]
fn oidc_metadata_requires_fixed_https_discovery_and_matches_runtime() {
    for url in [
        "http://issuer.example.test/.well-known/openid-configuration",
        "https://user:secret@issuer.example.test/discovery",
        "https://issuer.example.test/discovery?secret=credential",
        "https://issuer.example.test/discovery#fragment",
        "https://issuer.example.test:0/discovery",
        "https://issuer.example.test:99999/discovery",
        "https://issuer.example.test:/discovery",
        "https://[::1]:99999/discovery",
    ] {
        let mut verifier = FixtureVerifier::new(principal(None, &[], &[]));
        verifier.scheme = SecurityScheme::OpenIdConnect {
            discovery_url: url.into(),
        };
        let result = Api::new("unsafe metadata")
            .authenticator(verifier)
            .route(endpoint("/private", Access::Authenticated), || async {
                "private"
            })
            .check();
        assert!(result.is_err(), "invalid discovery URL accepted: {url}");
    }
    let discovery_url = "https://issuer.example.test/.well-known/openid-configuration";
    let mut verifier = FixtureVerifier::new(principal(None, &[], &[]));
    verifier.scheme = SecurityScheme::OpenIdConnect {
        discovery_url: discovery_url.into(),
    };
    let api = Api::new("oidc")
        .authenticator(verifier)
        .route(endpoint("/private", Access::Authenticated), || async {
            "private"
        });
    let doc = api.openapi().unwrap();
    assert_eq!(
        doc["components"]["securitySchemes"]["oidcAuth"],
        json!({"type":"openIdConnect","openIdConnectUrl":discovery_url})
    );
    assert_eq!(
        doc["paths"]["/private"]["get"]["security"],
        json!([{"oidcAuth":[]}])
    );
    let mut verifier = FixtureVerifier::new(principal(None, &[], &[]));
    verifier.scheme = SecurityScheme::OpenIdConnect {
        discovery_url: discovery_url.into(),
    };
    let mismatch = endpoint("/private", Access::Authenticated).contract(
        Contract::default().security(SecurityScheme::OpenIdConnect {
            discovery_url: "https://different.example.test/.well-known/openid-configuration".into(),
        }),
    );
    assert!(Api::new("different issuer metadata")
        .authenticator(verifier)
        .route(mismatch, never_called)
        .check()
        .is_err());
}

#[cfg(feature = "macros")]
#[apikit_rs::endpoint(method = GET, path = "/macro-private", access = authenticated,
    security = bearer, status = 200, operation_id = "verifiedMacro",
    summary = "A protected macro endpoint", errors(401))]
async fn macro_private() -> Json<u64> {
    Json(42)
}

#[cfg(feature = "macros")]
#[tokio::test]
async fn bearer_macro_metadata_resolves_to_the_actual_oidc_verifier() {
    let mut verifier = FixtureVerifier::new(principal(None, &[], &[]));
    verifier.scheme = SecurityScheme::OpenIdConnect {
        discovery_url: "https://issuer.example.test/.well-known/openid-configuration".into(),
    };
    let api = apikit_rs::routes!(
        Api::new("macro oidc").authenticator(verifier),
        macro_private
    );
    let spec = api.openapi().unwrap();
    assert_eq!(
        spec["paths"]["/macro-private"]["get"]["security"],
        json!([{"oidcAuth":[]}])
    );
    assert!(matches!(
        api.endpoints()[0].contract.security,
        Some(SecurityScheme::OpenIdConnect { .. })
    ));
    let running = api.build().await.unwrap();
    assert_problem(
        running
            .router()
            .oneshot(request("/macro-private", false))
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(
        running
            .router()
            .oneshot(request("/macro-private", true))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    running.shutdown().await.unwrap();
}

#[cfg(feature = "schema-validation")]
mod deferred_expiry {
    use super::*;
    use apikit_rs::{
        axum::body::{Bytes, HttpBody},
        SchemaValidation,
    };
    use http_body::Frame;
    use std::{
        future::Future,
        pin::Pin,
        sync::Mutex,
        task::{Context, Poll},
    };
    use tokio::sync::oneshot;

    struct ExpiringVerifier(Arc<AtomicUsize>);

    #[async_trait]
    impl Authenticator for ExpiringVerifier {
        async fn authenticate(
            &self,
            headers: &HeaderMap,
            _: &OperationContext,
        ) -> Result<PrincipalContext, AuthenticationError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            if bearer_token(headers)? != "fixture-token" {
                return Err(AuthenticationError::InvalidCredentials);
            }
            // Start the credential lifetime after application/schema startup.
            Ok(PrincipalContext::from_verified(
                PrincipalId::new(
                    IssuerId::new("https://issuer.example.test").unwrap(),
                    SubjectId::new("verified-subject").unwrap(),
                ),
                None,
                [],
                [],
                AuthenticationMethod::Custom,
                Some(SystemTime::now() + Duration::from_millis(250)),
            )
            .unwrap())
        }

        fn security_scheme(&self) -> SecurityScheme {
            SecurityScheme::Bearer
        }
    }

    struct GatedJsonBody {
        entered: Option<oneshot::Sender<()>>,
        release: oneshot::Receiver<Bytes>,
        done: bool,
    }

    impl HttpBody for GatedJsonBody {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            if self.done {
                return Poll::Ready(None);
            }
            if let Some(entered) = self.entered.take() {
                let _ = entered.send(());
            }
            match Pin::new(&mut self.release).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(bytes)) => {
                    self.done = true;
                    Poll::Ready(Some(Ok(Frame::data(bytes))))
                }
                Poll::Ready(Err(_)) => {
                    self.done = true;
                    Poll::Ready(Some(Err(std::io::Error::other("test body gate closed"))))
                }
            }
        }
    }

    #[tokio::test]
    async fn schema_reads_recheck_credential_expiry_before_dispatch_and_response_return() {
        for outgoing in [false, true] {
            let (entered, waiting) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let mut gated = Some(GatedJsonBody {
                entered: Some(entered),
                release: released,
                done: false,
            });
            let response_gate = Arc::new(Mutex::new(if outgoing { gated.take() } else { None }));
            let verifications = Arc::new(AtomicUsize::new(0));
            let handler_calls = Arc::new(AtomicUsize::new(0));
            let schema = json!({"type":"object", "required":["value"],
                "properties":{"value":{"type":"integer"}}, "additionalProperties":false});
            let running = Api::new("deferred credential expiry")
                .authenticator(ExpiringVerifier(verifications.clone()))
                .schema_validation(SchemaValidation::new(4096))
                .config(Config {
                    request_timeout: Duration::from_secs(3),
                    ..Config::default()
                })
                .route(
                    Endpoint::new(HttpMethod::Post, "/private", Access::Authenticated, 200)
                        .contract(
                            Contract::default()
                                .request_json(schema.clone())
                                .response_json(schema),
                        ),
                    {
                        let handler_calls = handler_calls.clone();
                        let response_gate = response_gate.clone();
                        move |Extension(principal): Extension<PrincipalContext>| {
                            let handler_calls = handler_calls.clone();
                            let response_gate = response_gate.clone();
                            async move {
                                handler_calls.fetch_add(1, Ordering::SeqCst);
                                assert_eq!(principal.subject().as_str(), "verified-subject");
                                let body = response_gate.lock().unwrap().take();
                                if let Some(body) = body {
                                    (
                                        [(header::CONTENT_TYPE, "application/json")],
                                        Body::new(body),
                                    )
                                        .into_response()
                                } else {
                                    Json(json!({"value": 1})).into_response()
                                }
                            }
                        }
                    },
                )
                .build()
                .await
                .unwrap();
            let input_body = gated
                .map(Body::new)
                .unwrap_or_else(|| Body::from("{\"value\":1}"));
            let input = Request::builder()
                .method("POST")
                .uri("/private")
                .header(header::AUTHORIZATION, "Bearer fixture-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(input_body)
                .unwrap();
            let pending = tokio::spawn(running.router().oneshot(input));
            tokio::time::timeout(Duration::from_secs(1), waiting)
                .await
                .expect("the selected schema body read started")
                .unwrap();
            // Expire while the schema read owns the body; releasing the gate
            // must not dispatch or return a protected successful response.
            tokio::time::sleep(Duration::from_millis(500)).await;
            release.send(Bytes::from_static(b"{\"value\":1}")).unwrap();
            let response = tokio::time::timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let problem = assert_problem(response, StatusCode::UNAUTHORIZED).await;
            assert_eq!(problem["code"], "authentication_required");
            assert_eq!(verifications.load(Ordering::SeqCst), 1);
            assert_eq!(handler_calls.load(Ordering::SeqCst), usize::from(outgoing));
            running.shutdown().await.unwrap();
        }
    }
}
