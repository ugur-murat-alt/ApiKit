#![cfg(all(feature = "auth-oidc", feature = "auth-api-key"))]

//! Opt-in wire acceptance. The companion runner owns the HTTPS issuer/provider,
//! temporary CA and state files; this test accepts no external service URL.
//! The explicit OidcDocumentSource is the application's private-CA boundary.
//! APIKit's default public-egress restriction is deliberately left unchanged.

use apikit_rs::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        jwt::{JwtAlgorithm, JwtConfig},
        oidc::{OidcAuthenticator, OidcConfig, OidcDocumentSource},
        AuthenticationError, AuthenticationMethod, IssuerId, Permission, PrincipalContext,
        PrincipalId, SubjectId, TenantId,
    },
    axum::{extract::Extension, http::HeaderMap},
    core::{CancellationToken, OperationContext},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, ApiError, ApiResult, Authorizer, Endpoint, HttpMethod, RunningApi,
};
use async_trait::async_trait;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use reqwest::{Certificate, Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, task::JoinHandle};

const OLD_KEY: &str = "test-only-old-key-000000000000000000000000";
const NEW_KEY: &str = "test-only-new-key-111111111111111111111111";

#[derive(Deserialize)]
struct Fixture {
    marker: String,
    port: u16,
    expired_port: u16,
    ca: PathBuf,
    state: PathBuf,
    evidence: PathBuf,
}

impl Fixture {
    fn load() -> Self {
        assert_eq!(
            std::env::var("APIKIT_IDENTITY_ALLOW_WRITE").as_deref(),
            Ok("owned-loopback-only")
        );
        let path = PathBuf::from(
            std::env::var_os("APIKIT_IDENTITY_FIXTURE").expect("use the owned identity runner"),
        );
        let fixture: Self = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(fixture.marker, "apikit-owned-identity-v1");
        let parent = path.parent().unwrap().canonicalize().unwrap();
        for child in [&fixture.ca, &fixture.state, &fixture.evidence] {
            assert_eq!(child.parent().unwrap().canonicalize().unwrap(), parent);
        }
        assert_ne!(fixture.port, 0);
        assert_ne!(fixture.expired_port, 0);
        fixture
    }

    fn issuer(&self) -> String {
        format!("https://localhost:{}", self.port)
    }

    fn client(&self, port: u16, host: &str, trust_ca: bool) -> Client {
        let mut builder = Client::builder()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(3))
            .pool_max_idle_per_host(0)
            .resolve(host, SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        if trust_ca {
            builder = builder
                .add_root_certificate(Certificate::from_pem(&fs::read(&self.ca).unwrap()).unwrap());
        }
        builder.build().unwrap()
    }

    fn change(&self, key: &str, value: Value) {
        let mut state: Value = serde_json::from_slice(&fs::read(&self.state).unwrap()).unwrap();
        state[key] = value;
        let next = self.state.with_extension("next");
        fs::write(&next, serde_json::to_vec(&state).unwrap()).unwrap();
        fs::rename(next, &self.state).unwrap();
    }
}

#[derive(Clone)]
struct PrivateCaSource {
    client: Client,
    origin: String,
}

impl PrivateCaSource {
    async fn document(&self, url: &Url, max_bytes: usize) -> Result<Vec<u8>, AuthenticationError> {
        if url.origin().ascii_serialization() != self.origin
            || url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(AuthenticationError::Unavailable);
        }
        let mut response = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| AuthenticationError::Unavailable)?;
        if !response.status().is_success()
            || response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                != Some("application/json")
            || response
                .content_length()
                .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(AuthenticationError::Unavailable);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| AuthenticationError::Unavailable)?
        {
            if chunk.len() > max_bytes.saturating_sub(bytes.len()) {
                return Err(AuthenticationError::Unavailable);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

#[async_trait]
impl OidcDocumentSource for PrivateCaSource {
    async fn fetch(
        &self,
        url: &Url,
        max_bytes: usize,
        context: &OperationContext,
    ) -> Result<Vec<u8>, AuthenticationError> {
        context.run(self.document(url, max_bytes)).await?
    }
}

#[async_trait]
impl SecretProvider for PrivateCaSource {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "fixture" || reference.key() != "SERVICE" {
            return Err(SecretError::UnsupportedProvider);
        }
        let bytes = self
            .document(
                &Url::parse(&format!("{}/secret", self.origin)).unwrap(),
                8192,
            )
            .await
            .map_err(|_| SecretError::Unavailable)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| SecretError::Unavailable)?;
        SecretValue::new(
            value["value"]
                .as_str()
                .ok_or(SecretError::Unavailable)?
                .to_owned(),
        )
    }
}

struct CurrentEntitlements(PrivateCaSource);

#[async_trait]
impl Authorizer for CurrentEntitlements {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Verified identity required.",
        ))
    }

    async fn authorize_principal(
        &self,
        principal: &PrincipalContext,
        _: &HeaderMap,
        _: &Access,
    ) -> ApiResult<()> {
        if principal.subject().as_str() != "user-7"
            || principal.tenant().map(TenantId::as_str) != Some("tenant-a")
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Access denied.",
            ));
        }
        let bytes = self
            .0
            .document(
                &Url::parse(&format!("{}/entitlements", self.0.origin)).unwrap(),
                1024,
            )
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "entitlements_unavailable",
                    "Authorization unavailable.",
                )
            })?;
        let current: Value = serde_json::from_slice(&bytes).map_err(|_| ApiError::internal())?;
        if current["allowed"] != true {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Access denied.",
            ));
        }
        Ok(())
    }
}

fn oidc(issuer: &str, source: PrivateCaSource) -> OidcAuthenticator {
    let jwt = JwtConfig::new(issuer, "apikit-resource", [JwtAlgorithm::Rs256])
        .unwrap()
        .tenant_claim("tenant_id")
        .unwrap()
        .permissions_claim("permissions")
        .unwrap();
    OidcAuthenticator::with_source(
        OidcConfig::new(jwt)
            .unwrap()
            .refresh_policy(Duration::from_secs(1), Duration::from_secs(1))
            .unwrap(),
        Arc::new(source),
    )
    .unwrap()
}

fn token(issuer: &str, key: char, tenant: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = json!({"iss":issuer, "aud":"apikit-resource", "sub":"user-7", "exp":now+600, "nbf":now-1,
        "tenant_id":tenant, "permissions":["orders:read"]});
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(format!("key-{key}"));
    header.typ = Some("at+jwt".into());
    let der: &[u8] = match key {
        'a' => include_bytes!("fixtures/auth/rsa-a.der"),
        'b' => include_bytes!("fixtures/auth/rsa-b.der"),
        _ => unreachable!(),
    };
    encode(&header, &claims, &EncodingKey::from_rsa_der(der)).unwrap()
}

async fn serve(
    running: RunningApi,
) -> (
    String,
    CancellationToken,
    JoinHandle<Result<(), apikit_rs::AppError>>,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    let worker = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    (base, stop, worker)
}

async fn check_request(
    client: &Client,
    base: &str,
    header: &str,
    credential: &str,
    expected: StatusCode,
    name: &str,
    checks: &mut Vec<String>,
) {
    let response = client
        .get(format!("{base}/records"))
        .header(header, credential)
        .header("x-tenant-id", "untrusted-tenant")
        .header("x-user-id", "untrusted-user")
        .send()
        .await
        .expect("owned application request failed");
    assert_eq!(response.status(), expected, "{name}");
    let body = response
        .bytes()
        .await
        .expect("full response consumption required");
    assert!(body.len() < 4096);
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        !text.contains(credential) && !text.contains(OLD_KEY) && !text.contains(NEW_KEY),
        "credential leaked"
    );
    if expected == StatusCode::OK {
        assert!(text == "user-7:tenant-a" || text == "service:tenant-a");
    }
    checks.push(name.into());
}

async fn snapshot_expires() {
    // A real, declared one-second snapshot TTL, not a scheduler/readiness guess.
    // Wait beyond the most recent completed request so no stale key is accepted.
    tokio::time::sleep(Duration::from_millis(1100)).await;
}

#[tokio::test]
#[ignore = "requires scripts/run-identity-rotation-tests.py --allow-write and its owned HTTPS issuer"]
async fn owned_https_identity_rotation_and_revocation() {
    let fixture = Fixture::load();
    let issuer = fixture.issuer();
    let source = PrivateCaSource {
        client: fixture.client(fixture.port, "localhost", true),
        origin: issuer.clone(),
    };
    let mut checks = Vec::new();
    let context = || {
        OperationContext::new(
            tokio::time::Instant::now() + Duration::from_secs(4),
            CancellationToken::new(),
        )
    };

    let discovery = source
        .document(
            &Url::parse(&format!("{issuer}/.well-known/openid-configuration")).unwrap(),
            4096,
        )
        .await
        .unwrap();
    let discovery: Value = serde_json::from_slice(&discovery).unwrap();
    assert_eq!(discovery["issuer"], issuer);
    checks.push("verified_ca_hostname_document".into());

    for (name, port, host, trust_ca) in [
        ("untrusted_ca_rejected", fixture.port, "localhost", false),
        (
            "hostname_mismatch_rejected",
            fixture.port,
            "wrong.localhost",
            true,
        ),
        (
            "expired_certificate_rejected",
            fixture.expired_port,
            "localhost",
            true,
        ),
    ] {
        let origin = format!("https://{host}:{port}");
        let client = fixture.client(port, host, trust_ca);
        // Establish the native TLS failure itself, before issuer/JSON checks.
        // In particular a wrong-host HTTP response must not count as a pass
        // just because OIDC later rejects a mismatched discovery issuer.
        let error = client
            .get(format!("{origin}/.well-known/openid-configuration"))
            .send()
            .await
            .expect_err("invalid fixture certificate reached HTTP");
        assert!(
            error.is_connect(),
            "certificate rejection must happen while connecting"
        );
        assert!(
            error.status().is_none(),
            "TLS rejection cannot have an HTTP status"
        );
        let verifier = oidc(
            &origin,
            PrivateCaSource {
                client,
                origin: origin.clone(),
            },
        );
        assert_eq!(
            verifier.warm_up(&context()).await.unwrap_err(),
            AuthenticationError::Unavailable,
            "{name}"
        );
        checks.push(name.into());
    }
    // Private access remains explicit: the production default still refuses it.
    let private = JwtConfig::new(
        format!("https://127.0.0.1:{}", fixture.port),
        "apikit-resource",
        [JwtAlgorithm::Rs256],
    )
    .unwrap();
    assert!(OidcAuthenticator::new(OidcConfig::new(private).unwrap()).is_err());
    checks.push("default_private_egress_still_rejected".into());

    let handler_calls = Arc::new(AtomicUsize::new(0));
    let observed = handler_calls.clone();
    let running = Api::new("owned-identity-rotation")
        .authenticator(oidc(&issuer, source.clone()))
        .authorizer(CurrentEntitlements(source.clone()))
        .route(
            Endpoint::new(
                HttpMethod::Get,
                "/records",
                Access::Permission("orders:read".into()),
                200,
            ),
            move |Extension(principal): Extension<PrincipalContext>| {
                observed.fetch_add(1, Ordering::SeqCst);
                async move {
                    format!(
                        "{}:{}",
                        principal.subject().as_str(),
                        principal.tenant().unwrap().as_str()
                    )
                }
            },
        )
        .build()
        .await
        .unwrap();
    let (base, stop, worker) = serve(running).await;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let a = format!("Bearer {}", token(&issuer, 'a', "tenant-a"));
    let b = format!("Bearer {}", token(&issuer, 'b', "tenant-a"));
    check_request(
        &client,
        &base,
        "authorization",
        &a,
        StatusCode::OK,
        "initial_signed_identity_over_https",
        &mut checks,
    )
    .await;
    fixture.change("jwks", json!("ab"));
    snapshot_expires().await;
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::OK,
        "new_signing_key_accepted",
        &mut checks,
    )
    .await;
    check_request(
        &client,
        &base,
        "authorization",
        &a,
        StatusCode::OK,
        "overlap_old_key_still_valid",
        &mut checks,
    )
    .await;
    fixture.change("jwks", json!("b"));
    snapshot_expires().await;
    check_request(
        &client,
        &base,
        "authorization",
        &a,
        StatusCode::UNAUTHORIZED,
        "retired_signing_key_rejected_after_ttl",
        &mut checks,
    )
    .await;
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::OK,
        "replacement_key_survives_old_key_retirement",
        &mut checks,
    )
    .await;

    fixture.change("allowed", json!(false));
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::FORBIDDEN,
        "current_entitlement_revocation_denies_same_token",
        &mut checks,
    )
    .await;
    fixture.change("allowed", json!(true));
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::OK,
        "entitlement_restore_without_rebuild",
        &mut checks,
    )
    .await;
    let other_tenant = format!("Bearer {}", token(&issuer, 'b', "tenant-b"));
    check_request(
        &client,
        &base,
        "authorization",
        &other_tenant,
        StatusCode::FORBIDDEN,
        "signed_other_tenant_denied",
        &mut checks,
    )
    .await;
    fixture.change("entitlements_unavailable", json!(true));
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::SERVICE_UNAVAILABLE,
        "entitlement_outage_fails_closed",
        &mut checks,
    )
    .await;
    fixture.change("entitlements_unavailable", json!(false));

    fixture.change("issuer_unavailable", json!(true));
    snapshot_expires().await;
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::SERVICE_UNAVAILABLE,
        "expired_snapshot_issuer_outage_denies",
        &mut checks,
    )
    .await;
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::SERVICE_UNAVAILABLE,
        "outage_cooldown_never_falls_back_to_stale_keys",
        &mut checks,
    )
    .await;
    fixture.change("issuer_unavailable", json!(false));
    snapshot_expires().await;
    check_request(
        &client,
        &base,
        "authorization",
        &b,
        StatusCode::OK,
        "issuer_recovery_without_rebuild",
        &mut checks,
    )
    .await;
    assert_eq!(
        handler_calls.load(Ordering::SeqCst),
        6,
        "denials must never run the handler"
    );
    checks.push("denied_requests_never_reach_handler".into());
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    checks.push("issuer_application_graceful_shutdown".into());

    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("fixture-key-registry").unwrap(),
            SubjectId::new("service").unwrap(),
        ),
        Some(TenantId::new("tenant-a").unwrap()),
        [],
        [Permission::new("orders:read").unwrap()],
        AuthenticationMethod::ApiKey,
        None,
    )
    .unwrap();
    let verifier = ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(source),
        vec![ApiKeyCredential::new(
            SecretRef::parse("fixture:SERVICE").unwrap(),
            principal,
        )],
    )
    .unwrap();
    let running = Api::new("owned-secret-rotation")
        .authenticator(verifier)
        .route(
            Endpoint::new(
                HttpMethod::Get,
                "/records",
                Access::Permission("orders:read".into()),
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
    let (base, stop, worker) = serve(running).await;
    check_request(
        &client,
        &base,
        "x-api-key",
        OLD_KEY,
        StatusCode::OK,
        "initial_secret_resolved_over_https",
        &mut checks,
    )
    .await;
    fixture.change("secret", json!("new"));
    check_request(
        &client,
        &base,
        "x-api-key",
        OLD_KEY,
        StatusCode::UNAUTHORIZED,
        "old_secret_denied_on_next_request",
        &mut checks,
    )
    .await;
    check_request(
        &client,
        &base,
        "x-api-key",
        NEW_KEY,
        StatusCode::OK,
        "new_secret_accepted_without_rebuild",
        &mut checks,
    )
    .await;
    fixture.change("secret_unavailable", json!(true));
    check_request(
        &client,
        &base,
        "x-api-key",
        NEW_KEY,
        StatusCode::SERVICE_UNAVAILABLE,
        "secret_provider_outage_fails_closed",
        &mut checks,
    )
    .await;
    fixture.change("secret_unavailable", json!(false));
    check_request(
        &client,
        &base,
        "x-api-key",
        NEW_KEY,
        StatusCode::OK,
        "secret_provider_recovery_without_rebuild",
        &mut checks,
    )
    .await;
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    checks.push("secret_application_graceful_shutdown".into());
    fs::write(
        &fixture.evidence,
        serde_json::to_vec_pretty(&json!({"marker":"apikit-owned-identity-v1", "checks":checks}))
            .unwrap(),
    )
    .unwrap();
}
