#![cfg(feature = "auth-oidc")]

mod auth_support;

use apikit_rs::{
    auth::{
        jwt::{JwtAlgorithm, JwtConfig},
        oidc::{OidcAuthenticator, OidcConfig, OidcDocumentSource},
        AuthenticationError, AuthenticationMethod, Authenticator,
    },
    core::{CancellationToken, OperationContext, OperationError},
    SecurityScheme,
};
use async_trait::async_trait;
use auth_support::*;
use jsonwebtoken::{Algorithm, Header};
use reqwest::Url;
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

struct SequenceSource {
    documents: Mutex<VecDeque<Result<Vec<u8>, AuthenticationError>>>,
    urls: Mutex<Vec<String>>,
    contexts: Mutex<Vec<OperationContext>>,
}

impl SequenceSource {
    fn new(documents: impl IntoIterator<Item = Result<Vec<u8>, AuthenticationError>>) -> Self {
        Self {
            documents: Mutex::new(documents.into_iter().collect()),
            urls: Mutex::new(Vec::new()),
            contexts: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        self.urls.lock().unwrap().len()
    }
}

#[async_trait]
impl OidcDocumentSource for SequenceSource {
    async fn fetch(
        &self,
        url: &Url,
        max_bytes: usize,
        context: &OperationContext,
    ) -> Result<Vec<u8>, AuthenticationError> {
        context.check()?;
        assert_eq!(max_bytes, 256 * 1024);
        assert_eq!(url.scheme(), "https");
        assert!(url.username().is_empty());
        assert!(url.password().is_none());
        self.urls.lock().unwrap().push(url.as_str().to_owned());
        self.contexts.lock().unwrap().push(context.clone());
        self.documents
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected discovery/JWKS fetch")
    }
}

fn discovery() -> Vec<u8> {
    serde_json::to_vec(
        &json!({"issuer":"https://issuer.example","jwks_uri":"https://issuer.example/keys"}),
    )
    .unwrap()
}

fn oidc_config() -> OidcConfig {
    OidcConfig::new(config())
        .unwrap()
        .refresh_policy(Duration::from_secs(10), Duration::from_secs(2))
        .unwrap()
}

#[tokio::test]
async fn construction_is_offline_and_identity_uses_only_verified_access_claims() {
    let source = Arc::new(SequenceSource::new([Ok(discovery()), Ok(JWKS_A.to_vec())]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    assert_eq!(source.calls(), 0);
    verifier.check().unwrap();
    assert_eq!(source.calls(), 0);
    verifier.warm_up(&context()).await.unwrap();
    let principal = verifier
        .authenticate(&headers(&signed(&claims(), 'a')), &context())
        .await
        .unwrap();
    assert_eq!(
        principal.authentication_method(),
        AuthenticationMethod::Oidc
    );
    assert_eq!(principal.tenant().unwrap().as_str(), "tenant-a");
    assert_eq!(source.calls(), 2);
    assert_eq!(
        *source.urls.lock().unwrap(),
        [
            "https://issuer.example/.well-known/openid-configuration",
            "https://issuer.example/keys"
        ]
    );
    assert_eq!(
        verifier.security_scheme(),
        SecurityScheme::OpenIdConnect {
            discovery_url: "https://issuer.example/.well-known/openid-configuration".into()
        }
    );
    assert!(!format!("{verifier:?}").contains("issuer.example"));
}

#[tokio::test(start_paused = true)]
async fn rotated_jwks_replaces_old_keys_after_a_bounded_unknown_kid_refresh() {
    let source = Arc::new(SequenceSource::new([
        Ok(discovery()),
        Ok(JWKS_A.to_vec()),
        Ok(discovery()),
        Ok(JWKS_B.to_vec()),
    ]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    assert!(verifier
        .authenticate(&headers(&signed(&claims(), 'a')), &context())
        .await
        .is_ok());
    assert_eq!(source.calls(), 2);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(verifier
        .authenticate(&headers(&signed(&claims(), 'b')), &context())
        .await
        .is_ok());
    assert_eq!(source.calls(), 4);
    // Full replacement removes the old key; no unbounded stale-key union.
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'a')), &context())
            .await
            .unwrap_err(),
        AuthenticationError::InvalidCredentials
    );
    assert_eq!(source.calls(), 4);
    assert!(verifier
        .authenticate(&headers(&signed(&claims(), 'b')), &context())
        .await
        .is_ok());
}

#[tokio::test(start_paused = true)]
async fn unknown_kids_share_one_refresh_cooldown() {
    let source = Arc::new(SequenceSource::new([
        Ok(discovery()),
        Ok(JWKS_A.to_vec()),
        Ok(discovery()),
        Ok(JWKS_A.to_vec()),
    ]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    verifier.warm_up(&context()).await.unwrap();
    for _ in 0..8 {
        assert_eq!(
            verifier
                .authenticate(&headers(&signed(&claims(), 'b')), &context())
                .await
                .unwrap_err(),
            AuthenticationError::InvalidCredentials
        );
    }
    assert_eq!(source.calls(), 2);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'b')), &context())
            .await
            .unwrap_err(),
        AuthenticationError::InvalidCredentials
    );
    assert_eq!(source.calls(), 4);
    let mut other = Header::new(Algorithm::RS256);
    other.typ = Some("at+jwt".into());
    other.kid = Some("another-unknown".into());
    assert_eq!(
        verifier
            .authenticate(
                &headers(&signed_with_header(&claims(), &other, 'b')),
                &context()
            )
            .await
            .unwrap_err(),
        AuthenticationError::InvalidCredentials
    );
    assert_eq!(source.calls(), 4);
}

#[tokio::test(start_paused = true)]
async fn stale_snapshots_are_not_used_when_refresh_fails() {
    let source = Arc::new(SequenceSource::new([
        Ok(discovery()),
        Ok(JWKS_A.to_vec()),
        Err(AuthenticationError::Unavailable),
    ]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    verifier.warm_up(&context()).await.unwrap();
    tokio::time::advance(Duration::from_secs(10)).await;
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'a')), &context())
            .await
            .unwrap_err(),
        AuthenticationError::Unavailable
    );
    // A failed attempt retains cooldown and never turns into stale success.
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'a')), &context())
            .await
            .unwrap_err(),
        AuthenticationError::Unavailable
    );
    assert_eq!(source.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn malformed_replacement_does_not_discard_the_unexpired_verified_snapshot() {
    let mut replacement: serde_json::Value = serde_json::from_slice(JWKS_B).unwrap();
    replacement["keys"].as_array_mut().unwrap().push(json!({
        "kid":"malformed-ed", "kty":"OKP", "crv":"Ed25519", "alg":"EdDSA", "x":"AA"
    }));
    let source = Arc::new(SequenceSource::new([
        Ok(discovery()),
        Ok(JWKS_A.to_vec()),
        Ok(discovery()),
        Ok(serde_json::to_vec(&replacement).unwrap()),
    ]));
    let jwt = JwtConfig::new(
        "https://issuer.example",
        "apikit-resource",
        [JwtAlgorithm::Rs256, JwtAlgorithm::EdDsa],
    )
    .unwrap();
    let config = OidcConfig::new(jwt)
        .unwrap()
        .refresh_policy(Duration::from_secs(10), Duration::from_secs(2))
        .unwrap();
    let verifier = OidcAuthenticator::with_source(config, source.clone()).unwrap();
    verifier.warm_up(&context()).await.unwrap();
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'b')), &context())
            .await
            .unwrap_err(),
        AuthenticationError::Unavailable
    );
    assert_eq!(source.calls(), 4);
    assert!(verifier
        .authenticate(&headers(&signed(&claims(), 'a')), &context())
        .await
        .is_ok());
    assert_eq!(source.calls(), 4);
}

#[tokio::test]
async fn discovery_issuer_origin_and_document_bounds_fail_closed() {
    for metadata in [
        json!({"issuer":"https://other.example","jwks_uri":"https://issuer.example/keys"}),
        json!({"issuer":"https://issuer.example/","jwks_uri":"https://issuer.example/keys"}),
        json!({"issuer":"https://issuer.example","jwks_uri":"https://other.example/keys"}),
        json!({"issuer":"https://issuer.example","jwks_uri":"http://issuer.example/keys"}),
        json!({"issuer":"https://issuer.example","jwks_uri":"https://user:password@issuer.example/keys"}),
        json!({"issuer":"https://issuer.example","jwks_uri":"https://issuer.example/keys?token=not-allowed"}),
    ] {
        let source = Arc::new(SequenceSource::new([Ok(
            serde_json::to_vec(&metadata).unwrap()
        )]));
        let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
        assert_eq!(
            verifier.warm_up(&context()).await.unwrap_err(),
            AuthenticationError::Unavailable
        );
        assert_eq!(source.calls(), 1);
    }
    let oversized = json!({
        "issuer": "https://issuer.example",
        "jwks_uri": "https://issuer.example/keys",
        "padding": "a".repeat(256 * 1024)
    });
    let source = Arc::new(SequenceSource::new([Ok(
        serde_json::to_vec(&oversized).unwrap()
    )]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source).unwrap();
    assert_eq!(
        verifier.warm_up(&context()).await.unwrap_err(),
        AuthenticationError::Unavailable
    );
    let source = Arc::new(SequenceSource::new([
        Ok(discovery()),
        Ok(b"{\"keys\":[]}".to_vec()),
    ]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source).unwrap();
    assert_eq!(
        verifier.warm_up(&context()).await.unwrap_err(),
        AuthenticationError::Unavailable
    );
}

#[tokio::test]
async fn an_explicit_extra_jwks_origin_is_respected() {
    let source = Arc::new(SequenceSource::new([
        Ok(serde_json::to_vec(
            &json!({"issuer":"https://issuer.example","jwks_uri":"https://keys.example/jwks"}),
        )
        .unwrap()),
        Ok(JWKS_A.to_vec()),
    ]));
    let config = oidc_config()
        .allow_jwks_origin("https://keys.example")
        .unwrap();
    let verifier = OidcAuthenticator::with_source(config, source.clone()).unwrap();
    assert!(verifier
        .authenticate(&headers(&signed(&claims(), 'a')), &context())
        .await
        .is_ok());
    assert_eq!(source.urls.lock().unwrap()[1], "https://keys.example/jwks");
}

#[tokio::test]
async fn untrusted_jwt_key_urls_are_rejected_without_remote_io() {
    let source = Arc::new(SequenceSource::new([]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("key-a".into());
    header.typ = Some("at+jwt".into());
    header.jku = Some("https://issuer.example/another-key-set".into());
    assert_eq!(
        verifier
            .authenticate(
                &headers(&signed_with_header(&claims(), &header, 'a')),
                &context()
            )
            .await
            .unwrap_err(),
        AuthenticationError::InvalidCredentials
    );
    assert_eq!(source.calls(), 0);
    header.jku = None;
    header.typ = Some("JWT".into());
    assert_eq!(
        verifier
            .authenticate(
                &headers(&signed_with_header(&claims(), &header, 'a')),
                &context()
            )
            .await
            .unwrap_err(),
        AuthenticationError::InvalidCredentials
    );
    assert_eq!(source.calls(), 0);
}

struct PendingSource {
    entered: tokio::sync::Notify,
    calls: AtomicUsize,
}

#[async_trait]
impl OidcDocumentSource for PendingSource {
    async fn fetch(
        &self,
        _url: &Url,
        _max_bytes: usize,
        _context: &OperationContext,
    ) -> Result<Vec<u8>, AuthenticationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        std::future::pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn refresh_contention_and_cancellation_do_not_spawn_or_queue_work() {
    let source = Arc::new(PendingSource {
        entered: tokio::sync::Notify::new(),
        calls: AtomicUsize::new(0),
    });
    let verifier = Arc::new(OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap());
    let cancellation = CancellationToken::new();
    let operation = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(30),
        cancellation.clone(),
    );
    let worker = {
        let verifier = verifier.clone();
        tokio::spawn(async move { verifier.warm_up(&operation).await })
    };
    source.entered.notified().await;
    assert_eq!(
        verifier.warm_up(&context()).await.unwrap_err(),
        AuthenticationError::Unavailable
    );
    assert_eq!(source.calls.load(Ordering::SeqCst), 1);
    cancellation.cancel();
    assert_eq!(
        worker.await.unwrap().unwrap_err(),
        AuthenticationError::Operation(OperationError::Cancelled)
    );
    // The cancelled attempt also spends the refresh interval.
    assert_eq!(
        verifier.warm_up(&context()).await.unwrap_err(),
        AuthenticationError::Unavailable
    );
    assert_eq!(source.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn custom_source_future_is_still_bounded_by_the_original_deadline() {
    let source = Arc::new(PendingSource {
        entered: tokio::sync::Notify::new(),
        calls: AtomicUsize::new(0),
    });
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    let operation = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(1),
        CancellationToken::new(),
    );
    assert_eq!(
        verifier.warm_up(&operation).await.unwrap_err(),
        AuthenticationError::Operation(OperationError::Deadline)
    );
    assert_eq!(source.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn insecure_or_credential_bearing_issuer_configuration_is_rejected() {
    for issuer in [
        "http://issuer.example",
        "https://name:password@issuer.example",
        "https://issuer.example?query=true",
        "https://issuer.example#fragment",
    ] {
        let jwt = JwtConfig::new(issuer, "apikit-resource", [JwtAlgorithm::Rs256]).unwrap();
        assert!(OidcConfig::new(jwt).is_err());
    }
    assert!(oidc_config()
        .allow_jwks_origin("https://keys.example/path")
        .is_err());
    assert!(oidc_config()
        .refresh_policy(Duration::ZERO, Duration::from_secs(1))
        .is_err());
    assert!(oidc_config()
        .refresh_policy(Duration::from_secs(1), Duration::from_secs(2))
        .is_err());
}

#[test]
fn default_oidc_transport_uses_managed_public_egress_policy() {
    for issuer in [
        "https://127.0.0.1",
        "https://10.1.2.3",
        "https://169.254.169.254",
        "https://[::1]",
        "https://issuer.example:0",
    ] {
        let jwt = JwtConfig::new(issuer, "apikit-resource", [JwtAlgorithm::Rs256]).unwrap();
        let config = OidcConfig::new(jwt).unwrap();
        assert!(matches!(
            OidcAuthenticator::new(config),
            Err(AuthenticationError::InvalidConfiguration)
        ));
    }
    let config = oidc_config()
        .allow_jwks_origin("https://127.0.0.1")
        .unwrap();
    assert!(matches!(
        OidcAuthenticator::new(config),
        Err(AuthenticationError::InvalidConfiguration)
    ));
    // Enterprise/custom sources retain their explicit trust boundary.
    let config = oidc_config()
        .allow_jwks_origin("https://127.0.0.1")
        .unwrap();
    let source = Arc::new(SequenceSource::new([]));
    assert!(OidcAuthenticator::with_source(config, source.clone()).is_ok());
    assert_eq!(source.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn default_oidc_transport_does_not_renew_cancelled_or_expired_budget() {
    let verifier = OidcAuthenticator::new(oidc_config()).unwrap();
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let cancelled = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(1),
        cancellation,
    );
    assert_eq!(
        verifier.warm_up(&cancelled).await.unwrap_err(),
        AuthenticationError::Operation(OperationError::Cancelled)
    );
    let expired = OperationContext::new(tokio::time::Instant::now(), CancellationToken::new());
    assert_eq!(
        verifier.warm_up(&expired).await.unwrap_err(),
        AuthenticationError::Operation(OperationError::Deadline)
    );
}

#[tokio::test]
async fn oidc_discovery_and_keys_receive_one_trace_deadline_and_cancellation() {
    let source = Arc::new(SequenceSource::new([Ok(discovery()), Ok(JWKS_A.to_vec())]));
    let verifier = OidcAuthenticator::with_source(oidc_config(), source.clone()).unwrap();
    let trace = apikit_rs::TraceContext::new_root();
    let cancellation = CancellationToken::new();
    let operation = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(3),
        cancellation.clone(),
    )
    .with_trace_context(trace.clone());
    verifier.warm_up(&operation).await.unwrap();
    let contexts = source.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 2);
    for context in contexts.iter() {
        assert_eq!(context.deadline(), operation.deadline());
        assert_eq!(
            context.trace_context().unwrap().trace_id(),
            trace.trace_id()
        );
    }
    cancellation.cancel();
    for context in contexts.iter() {
        assert_eq!(context.check(), Err(OperationError::Cancelled));
    }
}
