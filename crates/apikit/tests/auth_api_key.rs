#![cfg(feature = "auth-api-key")]

use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationError, AuthenticationMethod, Authenticator, IssuerId, Permission,
        PrincipalContext, PrincipalId, SubjectId, TenantId,
    },
    axum::{
        body::{to_bytes, Body},
        extract::Extension,
        http::{HeaderMap, HeaderValue, Request, StatusCode},
    },
    core::{CancellationToken, OperationContext, OperationError},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, Endpoint, HttpMethod,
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
            |Extension(principal): Extension<PrincipalContext>| async move {
                format!(
                    "{}:{}",
                    principal.subject().as_str(),
                    principal.tenant().unwrap().as_str()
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
