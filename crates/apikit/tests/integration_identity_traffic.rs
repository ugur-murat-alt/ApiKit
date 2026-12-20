//! Combined PR #9/#10/#11 invariants through the real request coordinator.
//! Credential verification uses deterministic test-only doubles; cryptographic
//! adapter behavior remains covered by the independent auth suites.
#![cfg(all(
    feature = "cache-memory",
    feature = "rate-limit",
    feature = "idempotency",
    feature = "http-cache"
))]

use apikit_rs::{
    auth::{bearer_token, AuthenticationError, Authenticator},
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Request, StatusCode},
        response::Response,
        Extension, Router,
    },
    core::{
        audit::{
            AuditActor, AuditActorKind, AuditCode, AuditDurability, AuditEvent, AuditOutcome,
            AuditRecord, AuditResourceRef, AuditSink, AuditSinkError, AuditTrail,
        },
        identity::{
            AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalContext,
            PrincipalId, SubjectId, TenantId,
        },
        metrics::{Metrics, OperationKind, OperationOutcome},
        OperationContext, OperationError, Registry, Resource, ResourceError, ResourceSpec,
    },
    http_cache::{HttpCachePolicy, HttpCacheScope},
    idempotency::IdempotencyPolicy,
    integrations::{
        cache::{CacheError, CacheStore, CacheValue, ScopedKey},
        coordination::CoordinationConfig,
        memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
        OperationBudget,
    },
    rate_limit::RatePolicy,
    traffic::{
        CacheBackend, CoordinationBackend, HttpCacheRule, IdempotencyRule, IdempotencyScope,
        KeyScope, RateRule, TrafficConfig, TrafficPolicy, TrustedScope,
    },
    Access, Api, ApiError, ApiResult, AppError, Authorizer, Config, Endpoint, FromScope,
    HttpMethod, RequestCancellation, RequestContext, SecurityScheme, TraceContext,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::Notify;
use tower::ServiceExt;

#[derive(Clone, Default)]
struct FixtureVerifier {
    calls: Arc<AtomicUsize>,
    observed: Arc<Mutex<Option<OperationContext>>>,
    cancel: Option<RequestCancellation>,
    expires_in: Option<Duration>,
}

fn verified(token: &str) -> Result<PrincipalContext, AuthenticationError> {
    verified_until(token, None)
}

fn verified_until(
    token: &str,
    expires_at: Option<SystemTime>,
) -> Result<PrincipalContext, AuthenticationError> {
    let (issuer, tenant, subject, permitted) = match token {
        "alice-a" => ("https://issuer-a.example", Some("tenant-a"), "alice", true),
        "alice-b" => ("https://issuer-a.example", Some("tenant-b"), "alice", true),
        "other-issuer" => ("https://issuer-b.example", Some("tenant-a"), "alice", true),
        "bob-a" => ("https://issuer-a.example", Some("tenant-a"), "bob", true),
        "no-permission" => ("https://issuer-a.example", Some("tenant-a"), "alice", false),
        "no-tenant" => ("https://issuer-a.example", None, "alice", true),
        _ => return Err(AuthenticationError::InvalidCredentials),
    };
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new(issuer).unwrap(),
            SubjectId::new(subject).unwrap(),
        ),
        tenant.map(|value| TenantId::new(value).unwrap()),
        [],
        permitted.then(|| Permission::new("records:read").unwrap()),
        AuthenticationMethod::Custom,
        expires_at,
    )
    .map_err(|_| AuthenticationError::InvalidCredentials)
}

#[async_trait]
impl Authenticator for FixtureVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.observed.lock().unwrap() = Some(context.clone());
        let principal = verified_until(
            bearer_token(headers)?,
            self.expires_in.map(|lifetime| SystemTime::now() + lifetime),
        )?;
        if let Some(cancellation) = &self.cancel {
            cancellation.cancel();
        }
        Ok(principal)
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
}

#[derive(Clone)]
struct AccessGate {
    allow: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}

impl Default for AccessGate {
    fn default() -> Self {
        Self {
            allow: Arc::new(AtomicBool::new(true)),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl Authorizer for AccessGate {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.allow.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "fixture_access_denied",
                "Access is denied.",
            ))
        }
    }
}

fn base(name: &str, verifier: FixtureVerifier, gate: AccessGate) -> Api {
    Api::new(name)
        .config(Config {
            request_timeout: Duration::from_secs(5),
            ..Config::default()
        })
        .authenticator(verifier)
        .authorizer(gate)
        .resource(ResourceSpec::new(
            "coordination",
            MemoryCoordinationResource(CoordinationConfig::default()),
        ))
        .resource(ResourceSpec::new(
            "responses",
            MemoryCacheResource(MemoryCacheConfig::default()),
        ))
        .traffic(TrafficConfig::new("identity-integration-v1"))
}

fn coordination() -> CoordinationBackend {
    CoordinationBackend::resource::<MemoryCoordinationStore>("coordination")
}

fn rate(limit: u64, scope: KeyScope) -> RateRule {
    RateRule::new(
        coordination(),
        RatePolicy::new(limit, Duration::from_secs(60)).unwrap(),
        scope,
    )
}

fn cached(scope: HttpCacheScope) -> TrafficPolicy {
    TrafficPolicy::new().http_cache(HttpCacheRule::new(
        CacheBackend::resource::<MemoryCache>("responses"),
        HttpCachePolicy::new(scope, Duration::from_secs(30)),
    ))
}

fn idempotent(policy: IdempotencyPolicy) -> TrafficPolicy {
    TrafficPolicy::new().idempotency(IdempotencyRule::new(
        coordination(),
        policy,
        IdempotencyScope::Principal,
    ))
}

fn protected(method: HttpMethod, path: &str) -> Endpoint {
    Endpoint::new(
        method,
        path,
        Access::Permission("records:read".into()),
        if method == HttpMethod::Post { 201 } else { 200 },
    )
}

fn request(method: &str, path: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::empty()).unwrap()
}

fn post(token: Option<&str>) -> Request<Body> {
    let mut request = request("POST", "/orders", token);
    request.headers_mut().insert(
        "idempotency-key",
        HeaderValue::from_static("fixture-operation-1"),
    );
    request
}

async fn send(router: &Router, request: Request<Body>) -> Response {
    tokio::time::timeout(Duration::from_secs(3), router.clone().oneshot(request))
        .await
        .unwrap()
        .unwrap()
}

async fn body(response: Response) -> String {
    String::from_utf8(to_bytes(response.into_body(), 8192).await.unwrap().to_vec()).unwrap()
}

fn principal_body(principal: &PrincipalContext) -> String {
    format!(
        "{}:{}:{}",
        principal.issuer().as_str(),
        principal.tenant().unwrap().as_str(),
        principal.subject().as_str()
    )
}

async fn must_not_dispatch() -> &'static str {
    panic!("denied authentication must not dispatch")
}

#[tokio::test]
async fn principal_quota_uses_the_final_verified_context_and_requires_its_tenant() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("scope", FixtureVerifier::default(), AccessGate::default())
        .traffic(TrafficConfig::new("scope-v1").principal_rate_limit(rate(1, KeyScope::Principal)))
        .route(protected(HttpMethod::Get, "/scope"), {
            let calls = calls.clone();
            move |Extension(principal): Extension<PrincipalContext>,
                  Extension(scope): Extension<TrustedScope>| {
                let calls = calls.clone();
                async move {
                    assert_eq!(scope, TrustedScope::from_principal(&principal).unwrap());
                    calls.fetch_add(1, Ordering::SeqCst);
                    principal_body(&principal)
                }
            }
        })
        .build()
        .await
        .unwrap();
    let router = running.router();
    let mut first = request("GET", "/scope", Some("alice-a"));
    first.extensions_mut().insert(
        TrustedScope::from_verified_identity("unrelated-tenant", "unrelated-actor").unwrap(),
    );
    first
        .headers_mut()
        .insert("x-tenant-id", HeaderValue::from_static("unrelated-tenant"));
    assert_eq!(
        body(send(&router, first).await).await,
        principal_body(&verified("alice-a").unwrap())
    );
    let mut repeated = request("GET", "/scope", Some("alice-a"));
    repeated
        .extensions_mut()
        .insert(TrustedScope::from_verified_identity("another-tenant", "another-actor").unwrap());
    assert_eq!(
        send(&router, repeated).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    for token in ["alice-b", "other-issuer", "bob-a"] {
        assert_eq!(
            send(&router, request("GET", "/scope", Some(token)))
                .await
                .status(),
            StatusCode::OK
        );
    }
    let mut tenantless = request("GET", "/scope", Some("no-tenant"));
    tenantless
        .extensions_mut()
        .insert(TrustedScope::from_verified_identity("tenant-a", "fallback-actor").unwrap());
    assert_eq!(
        send(&router, tenantless).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    drop(router);
    running.shutdown().await.unwrap();
}

#[derive(Clone, Default)]
struct DelayedCache {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    released: Arc<AtomicBool>,
}

#[async_trait]
impl CacheStore for DelayedCache {
    fn ttl(&self) -> Duration {
        Duration::from_secs(30)
    }

    async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        if !self.released.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(None)
    }

    async fn put(&self, _: &ScopedKey, _: CacheValue) -> Result<(), CacheError> {
        Ok(())
    }

    async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
        Ok(())
    }
}

#[async_trait]
impl Resource for DelayedCache {
    type Handle = Self;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(self.clone())
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[tokio::test]
async fn expiry_during_a_cache_lookup_denies_dispatch_without_reverifying_credentials() {
    let verifier = FixtureVerifier {
        expires_in: Some(Duration::from_millis(250)),
        ..FixtureVerifier::default()
    };
    let delayed = DelayedCache::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = Api::new("expiry during traffic")
        .authenticator(verifier.clone())
        .resource(ResourceSpec::new("delayed", delayed.clone()))
        .traffic(TrafficConfig::new("expired-cache-v1"))
        .route_with_traffic(
            protected(HttpMethod::Get, "/representation"),
            TrafficPolicy::new().http_cache(HttpCacheRule::new(
                CacheBackend::resource::<DelayedCache>("delayed"),
                HttpCachePolicy::new(HttpCacheScope::Principal, Duration::from_secs(30)),
            )),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        "must remain inaccessible after expiry"
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let active = tokio::spawn(router.clone().oneshot(request(
        "GET",
        "/representation",
        Some("alice-a"),
    )));
    tokio::time::timeout(Duration::from_secs(2), delayed.entered.notified())
        .await
        .unwrap();
    // The lookup has started after verification; cross the credential lifetime
    // while the same request is paused inside its owned cache operation.
    tokio::time::sleep(Duration::from_millis(500)).await;
    delayed.released.store(true, Ordering::SeqCst);
    delayed.release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(2), active)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    body(response).await;
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn public_cache_discards_prior_identity_when_a_verifier_is_configured() {
    let verifier = FixtureVerifier::default();
    let auth_calls = verifier.calls.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("public", verifier, AccessGate::default())
        .route_with_traffic(
            Endpoint::new(HttpMethod::Get, "/public", Access::Public, 200),
            cached(HttpCacheScope::Public),
            {
                let calls = calls.clone();
                move |principal: Option<Extension<PrincipalContext>>,
                      scope: Option<Extension<TrustedScope>>| {
                    let calls = calls.clone();
                    async move {
                        assert!(principal.is_none());
                        assert!(scope.is_none());
                        calls.fetch_add(1, Ordering::SeqCst);
                        "public representation"
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    for _ in 0..2 {
        let mut input = request("GET", "/public", None);
        let principal = verified("alice-a").unwrap();
        input
            .extensions_mut()
            .insert(TrustedScope::from_principal(&principal).unwrap());
        input.extensions_mut().insert(principal);
        assert_eq!(
            body(send(&router, input).await).await,
            "public representation"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(auth_calls.load(Ordering::SeqCst), 0);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_cache_partitions_verified_issuer_subject_and_tenant() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base(
        "cache identity",
        FixtureVerifier::default(),
        AccessGate::default(),
    )
    .route_with_traffic(
        protected(HttpMethod::Get, "/representation"),
        cached(HttpCacheScope::Principal),
        {
            let calls = calls.clone();
            move |Extension(principal): Extension<PrincipalContext>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    principal_body(&principal)
                }
            }
        },
    )
    .build()
    .await
    .unwrap();
    let router = running.router();
    for _ in 0..2 {
        for token in ["alice-a", "alice-b", "other-issuer", "bob-a"] {
            let response = send(&router, request("GET", "/representation", Some(token))).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                body(response).await,
                principal_body(&verified(token).unwrap())
            );
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn cache_hits_conditional_304_and_head_preserve_both_authentication_and_authorization() {
    let verifier = FixtureVerifier::default();
    let gate = AccessGate::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("cache access", verifier.clone(), gate.clone())
        .route_authorized_with_traffic(
            protected(HttpMethod::Get, "/representation"),
            AuthorizationPolicy::authenticated()
                .tenant(TenantId::new("tenant-a").unwrap())
                .require_permission(Permission::new("records:read").unwrap()),
            cached(HttpCacheScope::Principal),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        "private representation"
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let first = send(&router, request("GET", "/representation", Some("alice-a"))).await;
    let etag = first.headers()[header::ETAG].clone();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(body(first).await, "private representation");
    assert_eq!(
        send(&router, request("GET", "/representation", Some("alice-a")))
            .await
            .status(),
        StatusCode::OK
    );
    let mut conditional = request("GET", "/representation", Some("alice-a"));
    conditional
        .headers_mut()
        .insert(header::IF_NONE_MATCH, etag.clone());
    let not_modified = send(&router, conditional).await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    assert!(body(not_modified).await.is_empty());
    let mut another_tenant = request("GET", "/representation", Some("alice-b"));
    another_tenant
        .headers_mut()
        .insert(header::IF_NONE_MATCH, etag.clone());
    assert_eq!(
        send(&router, another_tenant).await.status(),
        StatusCode::FORBIDDEN
    );
    gate.allow.store(false, Ordering::SeqCst);
    for method in ["GET", "HEAD"] {
        let mut denied = request(method, "/representation", Some("alice-a"));
        denied
            .headers_mut()
            .insert(header::IF_NONE_MATCH, etag.clone());
        assert_eq!(send(&router, denied).await.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(
        send(&router, request("GET", "/representation", Some("alice-a")))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    for conditional in [false, true] {
        let mut denied = request("GET", "/representation", Some("invalid"));
        if conditional {
            denied
                .headers_mut()
                .insert(header::IF_NONE_MATCH, etag.clone());
        }
        assert_eq!(
            send(&router, denied).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 9);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 6);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn concurrent_duplicates_execute_once_and_completed_replay_reauthorizes() {
    let gate = AccessGate::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let running = base("duplicate access", FixtureVerifier::default(), gate.clone())
        .route_authorized_with_traffic(
            protected(HttpMethod::Post, "/orders"),
            AuthorizationPolicy::authenticated()
                .tenant(TenantId::new("tenant-a").unwrap())
                .require_permission(Permission::new("records:read").unwrap()),
            idempotent(IdempotencyPolicy::default()),
            {
                let calls = calls.clone();
                let entered = entered.clone();
                let release = release.clone();
                move || {
                    let calls = calls.clone();
                    let entered = entered.clone();
                    let release = release.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        entered.notify_one();
                        release.notified().await;
                        (StatusCode::CREATED, "recorded once")
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let original = tokio::spawn(router.clone().oneshot(post(Some("alice-a"))));
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    assert_eq!(
        send(&router, post(Some("alice-a"))).await.status(),
        StatusCode::CONFLICT
    );
    release.notify_one();
    let original = tokio::time::timeout(Duration::from_secs(2), original)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(original.status(), StatusCode::CREATED);
    let request_id = original.headers()["x-request-id"].clone();
    assert_eq!(body(original).await, "recorded once");
    let replay = send(&router, post(Some("alice-a"))).await;
    assert_eq!(replay.status(), StatusCode::CREATED);
    assert_eq!(replay.headers()["idempotency-replayed"], "true");
    assert_ne!(replay.headers()["x-request-id"], request_id);
    assert_eq!(body(replay).await, "recorded once");
    assert_eq!(
        send(&router, post(Some("alice-b"))).await.status(),
        StatusCode::FORBIDDEN
    );
    gate.allow.store(false, Ordering::SeqCst);
    assert_eq!(
        send(&router, post(Some("alice-a"))).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&router, post(None)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn replay_records_partition_verified_issuer_subject_and_tenant() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base(
        "replay identity",
        FixtureVerifier::default(),
        AccessGate::default(),
    )
    .route_with_traffic(
        protected(HttpMethod::Post, "/orders"),
        idempotent(IdempotencyPolicy::default()),
        {
            let calls = calls.clone();
            move |Extension(principal): Extension<PrincipalContext>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::CREATED, principal_body(&principal))
                }
            }
        },
    )
    .build()
    .await
    .unwrap();
    let router = running.router();
    for replayed in [false, true] {
        for token in ["alice-a", "alice-b", "other-issuer", "bob-a"] {
            let response = send(&router, post(Some(token))).await;
            assert_eq!(response.status(), StatusCode::CREATED);
            assert_eq!(
                response.headers().contains_key("idempotency-replayed"),
                replayed
            );
            assert_eq!(
                body(response).await,
                principal_body(&verified(token).unwrap())
            );
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn ingress_quota_and_auth_rejections_are_observed_once_before_any_shortcut() {
    let verifier = FixtureVerifier::default();
    let gate = AccessGate::default();
    let metrics = Metrics::new(32).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("early metrics", verifier.clone(), gate.clone())
        .metrics(metrics.clone())
        .traffic(
            TrafficConfig::new("early-metrics-v1").global_rate_limit(rate(3, KeyScope::Shared)),
        )
        .route_with_traffic(
            protected(HttpMethod::Get, "/representation"),
            cached(HttpCacheScope::Principal),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        "bounded"
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    for (token, status) in [
        ("invalid", StatusCode::UNAUTHORIZED),
        ("no-permission", StatusCode::FORBIDDEN),
        ("alice-a", StatusCode::OK),
        ("alice-a", StatusCode::TOO_MANY_REQUESTS),
    ] {
        let response = send(&router, request("GET", "/representation", Some(token))).await;
        assert_eq!(response.status(), status);
        assert!(response.headers().contains_key("x-request-id"));
        assert!(
            TraceContext::parse(response.headers()["traceparent"].to_str().unwrap(), None).is_ok()
        );
        // Inbound completion now includes the response body, including cached
        // representations and early authorization/quota problem responses.
        body(response).await;
    }
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 3);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let snapshot = metrics
        .operation(OperationKind::Inbound, "GET /representation")
        .unwrap()
        .snapshot();
    assert_eq!(
        (snapshot.started, snapshot.completed, snapshot.active),
        (4, 4, 0)
    );
    assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::ClientError), 3);
    assert_eq!(snapshot.latency.count, 4);
    let serialized = serde_json::to_string(&metrics.snapshot()).unwrap();
    for private in ["alice-a", "tenant-a", "no-permission", "issuer-a.example"] {
        assert!(!serialized.contains(private));
    }
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn auth_traffic_and_handler_share_the_parent_deadline_and_keep_unknown_claims() {
    let verifier = FixtureVerifier::default();
    let metrics = Metrics::new(32).unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let handler_context = Arc::new(Mutex::new(None::<OperationContext>));
    let running = base("shared deadline", verifier.clone(), AccessGate::default())
        .metrics(metrics.clone())
        .traffic(
            TrafficConfig::new("deadline-v1").principal_rate_limit(rate(4, KeyScope::Principal)),
        )
        .route_with_traffic(
            protected(HttpMethod::Post, "/orders"),
            idempotent(IdempotencyPolicy {
                processing_timeout: Duration::from_millis(5),
                ..IdempotencyPolicy::default()
            }),
            {
                let effects = effects.clone();
                let handler_context = handler_context.clone();
                move |FromScope(context): FromScope<RequestContext>,
                      FromScope(cancellation): FromScope<RequestCancellation>,
                      FromScope(operation): FromScope<OperationContext>| {
                    let effects = effects.clone();
                    let handler_context = handler_context.clone();
                    async move {
                        let budget = OperationBudget::from_request(&context, &cancellation);
                        assert_eq!(
                            budget.operation_context().deadline().into_std(),
                            context.deadline
                        );
                        assert_eq!(operation.deadline(), budget.operation_context().deadline());
                        *handler_context.lock().unwrap() = Some(budget.operation_context().clone());
                        effects.fetch_add(1, Ordering::SeqCst);
                        std::future::pending::<StatusCode>().await
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut input = post(Some("alice-a"));
    input.extensions_mut().insert(RequestContext {
        id: "trusted-parent".into(),
        deadline,
    });
    let timed_out = send(&router, input).await;
    assert_eq!(timed_out.status(), StatusCode::SERVICE_UNAVAILABLE);
    let auth_context = verifier.observed.lock().unwrap().clone().unwrap();
    let handler_context = handler_context.lock().unwrap().clone().unwrap();
    assert_eq!(auth_context.deadline().into_std(), deadline);
    assert_eq!(handler_context.deadline().into_std(), deadline);
    assert_eq!(auth_context.check(), Err(OperationError::Cancelled));
    assert_eq!(handler_context.check(), Err(OperationError::Cancelled));
    let duplicate = send(&router, post(Some("alice-a"))).await;
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    assert!(!duplicate.headers().contains_key(header::RETRY_AFTER));
    assert!(body(duplicate)
        .await
        .contains("idempotency_outcome_unknown"));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    let snapshot = metrics
        .operation(OperationKind::Inbound, "POST /orders")
        .unwrap()
        .snapshot();
    assert_eq!(
        (snapshot.started, snapshot.completed, snapshot.active),
        (2, 2, 0)
    );
    assert_eq!(snapshot.outcome_count(OperationOutcome::Deadline), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::ClientError), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

struct StartupCounter(Arc<AtomicUsize>);

#[async_trait]
impl Resource for StartupCounter {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[tokio::test]
async fn complete_traffic_metric_catalog_is_validated_before_resource_io() {
    let starts = Arc::new(AtomicUsize::new(0));
    // Eight slots fit the six built-in routing operations and GET/HEAD here.
    // The additional traffic/cache observation must be admitted before start.
    let result = Api::new("metric preflight")
        .metrics(Metrics::new(8).unwrap())
        .authenticator(FixtureVerifier::default())
        .resource(ResourceSpec::new(
            "responses",
            StartupCounter(starts.clone()),
        ))
        .traffic(TrafficConfig::new("metric-preflight-v1"))
        .route_with_traffic(
            protected(HttpMethod::Get, "/representation"),
            cached(HttpCacheScope::Principal),
            must_not_dispatch,
        )
        .build()
        .await;
    assert!(matches!(result, Err(AppError::Invalid(_))));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancellation_during_verifier_completion_stops_scoped_work_and_is_counted_once() {
    let cancellation = RequestCancellation::new();
    let verifier = FixtureVerifier {
        cancel: Some(cancellation.clone()),
        ..FixtureVerifier::default()
    };
    let gate = AccessGate::default();
    let metrics = Metrics::new(32).unwrap();
    let running = base("cancelled auth", verifier.clone(), gate.clone())
        .metrics(metrics.clone())
        .traffic(
            TrafficConfig::new("cancelled-auth-v1")
                .principal_rate_limit(rate(1, KeyScope::Principal)),
        )
        .route(protected(HttpMethod::Get, "/cancelled"), must_not_dispatch)
        .build()
        .await
        .unwrap();
    let router = running.router();
    let mut input = request("GET", "/cancelled", Some("alice-a"));
    input.extensions_mut().insert(cancellation);
    let response = send(&router, input).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(body(response).await.contains("request_cancelled"));
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 0);
    let snapshot = metrics
        .operation(OperationKind::Inbound, "GET /cancelled")
        .unwrap()
        .snapshot();
    assert_eq!(
        (snapshot.started, snapshot.completed, snapshot.active),
        (1, 1, 0)
    );
    assert_eq!(snapshot.outcome_count(OperationOutcome::Cancelled), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::ServerError), 0);
    drop(router);
    running.shutdown().await.unwrap();
}

#[derive(Default)]
struct RecordingAuditSink {
    records: Mutex<Vec<AuditRecord>>,
    contexts: Mutex<Vec<OperationContext>>,
}

#[async_trait]
impl AuditSink for RecordingAuditSink {
    async fn append(
        &self,
        record: &AuditRecord,
        context: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        self.records.lock().unwrap().push(record.clone());
        self.contexts.lock().unwrap().push(context.clone());
        Ok(AuditDurability::Buffered)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        Ok(())
    }
}

#[tokio::test]
async fn verified_audit_actor_keeps_redaction_trace_and_original_operation_context() {
    let verifier = FixtureVerifier::default();
    let sink = Arc::new(RecordingAuditSink::default());
    let audit = AuditTrail::new(sink.clone(), 2).unwrap();
    let running = base("verified audit", verifier.clone(), AccessGate::default())
        .route(protected(HttpMethod::Get, "/audited"), {
            let audit = audit.clone();
            move |Extension(principal): Extension<PrincipalContext>,
                  FromScope(trace): FromScope<TraceContext>,
                  FromScope(operation): FromScope<OperationContext>| {
                let audit = audit.clone();
                async move {
                    assert_eq!(principal.tenant().unwrap().as_str(), "tenant-a");
                    let event = AuditEvent::new(
                        AuditActor::from_principal(AuditActorKind::User, &principal).unwrap(),
                        AuditCode::new("record.read").unwrap(),
                        AuditResourceRef::new(AuditCode::new("record").unwrap()),
                        AuditOutcome::Succeeded,
                    )
                    .with_correlation(&trace);
                    assert_eq!(
                        operation.trace_context().unwrap().traceparent(),
                        trace.traceparent()
                    );
                    audit.record(event, &operation).await.unwrap();
                    "audited"
                }
            }
        })
        .build()
        .await
        .unwrap();
    let router = running.router();
    let mut input = request("GET", "/audited", Some("alice-a"));
    input.extensions_mut().insert(verified("alice-b").unwrap());
    let response = send(&router, input).await;
    assert_eq!(response.status(), StatusCode::OK);
    let trace =
        TraceContext::parse(response.headers()["traceparent"].to_str().unwrap(), None).unwrap();
    let record = sink.records.lock().unwrap()[0].clone();
    assert_eq!(record.actor_kind, AuditActorKind::User);
    assert_eq!(record.actor_id.as_deref(), Some("[REDACTED]"));
    assert_eq!(record.tenant_id.as_deref(), Some("[REDACTED]"));
    assert_eq!(record.correlation, Some((&trace).into()));
    let serialized = serde_json::to_string(&record).unwrap();
    for private in [
        "alice-a",
        "alice-b",
        "tenant-a",
        "tenant-b",
        "issuer-a.example",
        "records:read",
    ] {
        assert!(!serialized.contains(private));
    }
    let auth_context = verifier.observed.lock().unwrap().clone().unwrap();
    let audit_context = sink.contexts.lock().unwrap()[0].clone();
    assert_eq!(auth_context.deadline(), audit_context.deadline());
    assert_eq!(
        auth_context.trace_context().unwrap().traceparent(),
        audit_context.trace_context().unwrap().traceparent()
    );
    assert_eq!(body(response).await, "audited");
    assert_eq!(audit_context.check(), Err(OperationError::Cancelled));
    audit.close();
    drop(router);
    running.shutdown().await.unwrap();
}
