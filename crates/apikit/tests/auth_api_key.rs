#![cfg(feature = "auth-api-key")]

use apikit_rs::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationError, AuthenticationMethod, Authenticator, IssuerId, Permission,
        PrincipalContext, PrincipalId, SubjectId, TenantId,
    },
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, HeaderValue, Request, StatusCode},
    },
    core::{CancellationToken, OperationContext, OperationError},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, AuthenticatedRequest, Endpoint, FromScope, HttpMethod, TraceContext,
};
use async_trait::async_trait;
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::{Duration, SystemTime},
};
use tower::ServiceExt;

const OLD_KEY: &str = "test-only-old-key-000000000000000000000000";
const NEW_KEY: &str = "test-only-new-key-111111111111111111111111";

#[derive(Default)]
struct Provider(RwLock<BTreeMap<String, String>>);

impl Provider {
    fn put(&self, key: &str, value: &str) {
        self.0.write().unwrap().insert(key.into(), value.into());
    }
}

#[async_trait]
impl SecretProvider for Provider {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        self.0
            .read()
            .unwrap()
            .get(reference.key())
            .cloned()
            .ok_or(SecretError::Missing)
            .and_then(SecretValue::new)
    }
}

fn principal(expiration: Option<SystemTime>) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("server-key-registry").unwrap(),
            SubjectId::new("service-a").unwrap(),
        ),
        Some(TenantId::new("tenant-a").unwrap()),
        [],
        [Permission::new("records:read").unwrap()],
        AuthenticationMethod::ApiKey,
        expiration,
    )
    .unwrap()
}

fn record(reference: &str, principal: PrincipalContext) -> ApiKeyCredential {
    ApiKeyCredential::new(SecretRef::parse(reference).unwrap(), principal)
}

fn budget() -> OperationContext {
    OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

fn headers(key: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", HeaderValue::from_str(key).unwrap());
    headers
}

#[tokio::test]
async fn real_runtime_installs_only_server_assigned_identity_and_denies_bad_keys() {
    let provider = Arc::new(Provider::default());
    provider.put("SERVICE", OLD_KEY);
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        provider,
        vec![record("test:SERVICE", principal(None))],
    )
    .unwrap();
    let running = Api::new("keys")
        .authenticator(verifier)
        .route(
            Endpoint::new(
                HttpMethod::Get,
                "/records",
                Access::Permission("records:read".into()),
                200,
            ),
            |request: AuthenticatedRequest,
             FromScope(operation): FromScope<OperationContext>,
             FromScope(trace): FromScope<TraceContext>| async move {
                assert_eq!(request.operation.deadline(), operation.deadline());
                assert_eq!(request.operation.trace_context(), Some(&trace));
                assert_eq!(request.trace, trace);
                assert!(request.operation.check().is_ok());
                format!(
                    "{}:{}",
                    request.principal.subject().as_str(),
                    request.principal.tenant().unwrap().as_str()
                )
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/records")
                .header("x-api-key", OLD_KEY)
                .header("x-tenant-id", "tenant-b")
                .header("x-user-id", "administrator")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        &to_bytes(response.into_body(), 1024).await.unwrap()[..],
        b"service-a:tenant-a"
    );
    for key in [None, Some(NEW_KEY), Some("too-short")] {
        let mut request = Request::builder().uri("/records");
        if let Some(key) = key {
            request = request.header("x-api-key", key);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()["www-authenticate"], "ApiKey");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(!text.contains(OLD_KEY) && !text.contains(NEW_KEY) && !text.contains("service-a"));
    }
    let response = router
        .oneshot(
            Request::builder()
                .uri("/records")
                .header("x-api-key", OLD_KEY)
                .header("x-api-key", NEW_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn managed_context_on_public_route_fails_closed() {
    let provider = Arc::new(Provider::default());
    provider.put("SERVICE", OLD_KEY);
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        provider,
        vec![record("test:SERVICE", principal(None))],
    )
    .unwrap();
    let running = Api::new("public context")
        .authenticator(verifier)
        .route(
            Endpoint::new(HttpMethod::Get, "/public", Access::Public, 200),
            |_: AuthenticatedRequest| async { "unexpected context" },
        )
        .build()
        .await
        .unwrap();
    let mut input = Request::builder()
        .uri("/public")
        .header("x-api-key", OLD_KEY)
        .body(Body::empty())
        .unwrap();
    input.extensions_mut().insert(principal(None));
    let response = running.router().oneshot(input).await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    drop(response);
    running.shutdown().await.unwrap();
}

#[cfg(feature = "macros")]
#[apikit_rs::endpoint(method = GET, path = "/context", access = authenticated, api_key = "x-api-key",
    status = 200, operation_id = "managedContext", summary = "Read verified identity", errors(401, 403))]
async fn macro_context(request: AuthenticatedRequest) -> String {
    request.principal.subject().as_str().to_owned()
}

#[cfg(feature = "macros")]
#[tokio::test]
async fn context_macro_and_builder_use_the_same_contract_and_real_verifier() {
    use apikit_rs::{auth::AuthorizationPolicy, RoutePolicy};

    let app = || {
        let provider = Arc::new(Provider::default());
        provider.put("SERVICE", OLD_KEY);
        let verifier = ApiKeyAuthenticator::new(
            "x-api-key",
            provider,
            vec![record("test:SERVICE", principal(None))],
        )
        .unwrap();
        Api::new("context contract").authenticator(verifier)
    };
    let policy =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    let builder = app().route_with_policy(macro_context::metadata(), &policy, macro_context);
    let generated = macro_context::register_with_policy(app(), &policy);
    assert_eq!(builder.openapi().unwrap(), generated.openapi().unwrap());
    for api in [builder, generated] {
        let running = api.build().await.unwrap();
        for (credential, status) in [
            (OLD_KEY, StatusCode::OK),
            (NEW_KEY, StatusCode::UNAUTHORIZED),
        ] {
            let response = running
                .router()
                .oneshot(
                    Request::builder()
                        .uri("/context")
                        .header("x-api-key", credential)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            if status == StatusCode::OK {
                assert_eq!(body.as_ref(), b"service-a");
            }
        }
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn provider_rotation_is_visible_without_rebuilding_and_expiry_is_enforced() {
    let provider = Arc::new(Provider::default());
    provider.put("SERVICE", OLD_KEY);
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        provider.clone(),
        vec![record("test:SERVICE", principal(None))],
    )
    .unwrap();
    assert!(verifier
        .authenticate(&headers(OLD_KEY), &budget())
        .await
        .is_ok());
    provider.put("SERVICE", NEW_KEY);
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &budget()).await,
        Err(AuthenticationError::InvalidCredentials)
    ));
    assert!(verifier
        .authenticate(&headers(NEW_KEY), &budget())
        .await
        .is_ok());
    let expired = ApiKeyAuthenticator::new(
        "x-api-key",
        provider,
        vec![record(
            "test:SERVICE",
            principal(Some(SystemTime::now() - Duration::from_secs(1))),
        )],
    )
    .unwrap();
    assert!(matches!(
        expired.authenticate(&headers(NEW_KEY), &budget()).await,
        Err(AuthenticationError::InvalidCredentials)
    ));
}

#[tokio::test]
async fn provider_failure_or_duplicate_key_material_never_selects_a_partial_identity() {
    let provider = Arc::new(Provider::default());
    provider.put("FIRST", OLD_KEY);
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        provider.clone(),
        vec![
            record("test:FIRST", principal(None)),
            record("test:SECOND", principal(None)),
        ],
    )
    .unwrap();
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &budget()).await,
        Err(AuthenticationError::Unavailable)
    ));
    provider.put("SECOND", OLD_KEY);
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &budget()).await,
        Err(AuthenticationError::Unavailable)
    ));
    provider.put("SECOND", "invalid-provider-value");
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &budget()).await,
        Err(AuthenticationError::Unavailable)
    ));
}

#[tokio::test]
async fn configured_keys_are_checked_without_a_request_and_without_naming_them() {
    let provider = Arc::new(Provider::default());
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        provider.clone(),
        vec![
            record("test:FIRST", principal(None)),
            record("test:SECOND", principal(None)),
        ],
    )
    .unwrap();
    provider.put("FIRST", OLD_KEY);
    let unread = verifier.check_credentials(&budget()).await.unwrap_err();
    assert!(unread.unavailable, "{unread}");
    for second in [
        "short-key",
        "a key with spaces that is long enough",
        OLD_KEY,
    ] {
        provider.put("SECOND", second);
        let defect = verifier.check_credentials(&budget()).await.unwrap_err();
        assert!(!defect.unavailable);
        let text = format!("{defect} {defect:?}");
        assert!(text.contains("API key 2 of 2 for header x-api-key"));
        assert!(!text.contains(second) && !text.contains("SECOND"), "{text}");
    }
    provider.put("SECOND", NEW_KEY);
    assert_eq!(verifier.check_credentials(&budget()).await, Ok(()));
}

struct PendingProvider;
#[async_trait]
impl SecretProvider for PendingProvider {
    async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
        std::future::pending().await
    }
}

struct CancellingProvider(CancellationToken);

#[async_trait]
impl SecretProvider for CancellingProvider {
    async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
        self.0.cancel();
        SecretValue::new(OLD_KEY.to_owned())
    }
}

#[tokio::test]
async fn ready_provider_result_cannot_authenticate_after_cancellation() {
    let cancellation = CancellationToken::new();
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(CancellingProvider(cancellation.clone())),
        vec![record("test:SERVICE", principal(None))],
    )
    .unwrap();
    let context = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(5),
        cancellation,
    );
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &context).await,
        Err(AuthenticationError::Operation(OperationError::Cancelled))
    ));
}

#[tokio::test(start_paused = true)]
async fn provider_uses_original_deadline_and_cancellation() {
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(PendingProvider),
        vec![record("test:SERVICE", principal(None))],
    )
    .unwrap();
    let token = CancellationToken::new();
    let context = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(1),
        token.clone(),
    );
    token.cancel();
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &context).await,
        Err(AuthenticationError::Operation(OperationError::Cancelled))
    ));
    let started = tokio::time::Instant::now();
    let context = OperationContext::new(started + Duration::from_secs(1), CancellationToken::new());
    assert!(matches!(
        verifier.authenticate(&headers(OLD_KEY), &context).await,
        Err(AuthenticationError::Operation(OperationError::Deadline))
    ));
    assert_eq!(
        tokio::time::Instant::now() - started,
        Duration::from_secs(1)
    );
}

#[test]
fn ambiguous_api_key_configuration_is_rejected_without_provider_io() {
    let provider = Arc::new(Provider::default());
    for header in [
        "authorization",
        "cookie",
        "origin",
        "host",
        "x-forwarded-user",
        "bad name",
    ] {
        assert!(ApiKeyAuthenticator::new(
            header,
            provider.clone(),
            vec![record("test:SERVICE", principal(None))]
        )
        .is_err());
    }
    assert!(ApiKeyAuthenticator::new("x-api-key", provider.clone(), vec![]).is_err());
    assert!(ApiKeyAuthenticator::new(
        "x-api-key",
        provider.clone(),
        vec![
            record("test:SERVICE", principal(None)),
            record("test:SERVICE", principal(None))
        ]
    )
    .is_err());
    let credential = record("test:SERVICE", principal(None));
    assert!(!format!("{credential:?}").contains("service-a"));
}
