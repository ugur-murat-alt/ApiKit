//! Cross-module registry-schema checks on the real request lifecycle.
//! The verifier is a deterministic test-only double, never a sample auth provider.
#![cfg(all(
    feature = "schema-validation",
    feature = "http-cache",
    feature = "idempotency",
    feature = "cache-memory"
))]

use apikit_rs::{
    auth::{bearer_token, AuthenticationError, Authenticator},
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode},
        response::{IntoResponse, Response},
        Json, Router,
    },
    core::{
        identity::{
            AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId, SubjectId, TenantId,
        },
        OperationContext, ResourceSpec,
    },
    http_cache::{HttpCachePolicy, HttpCacheScope},
    idempotency::{ClaimOutcome, IdempotencyPolicy, InspectionState},
    integrations::{
        coordination::CoordinationConfig,
        memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
        OperationBudget,
    },
    traffic::{
        CacheBackend, CoordinationBackend, HttpCacheRule, IdempotencyRule, IdempotencyScope,
        TrafficConfig, TrafficPolicy, TrustedScope,
    },
    Access, Api, Config, Contract, Endpoint, HttpMethod, SchemaValidation, SecurityScheme,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt;

#[derive(Clone)]
struct FixtureVerifier {
    allow: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}
impl Default for FixtureVerifier {
    fn default() -> Self {
        Self {
            allow: Arc::new(AtomicBool::new(true)),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}
fn principal() -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("https://schema-fixture.example").unwrap(),
            SubjectId::new("fixture-user").unwrap(),
        ),
        Some(TenantId::new("fixture-tenant").unwrap()),
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}
#[async_trait]
impl Authenticator for FixtureVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.allow.load(Ordering::SeqCst) || bearer_token(headers)? != "schema-fixture" {
            return Err(AuthenticationError::InvalidCredentials);
        }
        Ok(principal())
    }
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
}
fn base(name: &str, verifier: FixtureVerifier) -> Api {
    Api::new(name)
        .authenticator(verifier)
        .schema_validation(SchemaValidation::default())
        .resource(ResourceSpec::new(
            "coordination",
            MemoryCoordinationResource(CoordinationConfig::default()),
        ))
        .resource(ResourceSpec::new(
            "responses",
            MemoryCacheResource(MemoryCacheConfig::default()),
        ))
        .traffic(TrafficConfig::new("schema-traffic-v1"))
}
fn schema() -> Value {
    json!({"type":"object", "required":["value"], "additionalProperties":false,
        "properties":{"value":{"type":"integer", "minimum":1}}})
}
fn endpoint(method: HttpMethod, access: Access) -> Endpoint {
    let mut contract = Contract::default().response_json(schema());
    if method == HttpMethod::Post {
        contract = contract.request_json(schema());
    }
    Endpoint::new(
        method,
        if method == HttpMethod::Post {
            "/orders"
        } else {
            "/data"
        },
        access,
        if method == HttpMethod::Post { 201 } else { 200 },
    )
    .contract(contract)
}
fn cached(scope: HttpCacheScope) -> TrafficPolicy {
    TrafficPolicy::new().http_cache(HttpCacheRule::new(
        CacheBackend::resource::<MemoryCache>("responses"),
        HttpCachePolicy::new(scope, Duration::from_secs(30)),
    ))
}
fn idempotent() -> TrafficPolicy {
    TrafficPolicy::new().idempotency(IdempotencyRule::new(
        CoordinationBackend::resource::<MemoryCoordinationStore>("coordination"),
        IdempotencyPolicy::default(),
        IdempotencyScope::Principal,
    ))
}
fn get(method: &str, authenticated: bool) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri("/data");
    if authenticated {
        builder = builder.header(header::AUTHORIZATION, "Bearer schema-fixture");
    }
    builder.body(Body::empty()).unwrap()
}
fn post(body: &'static str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/orders")
        .header(header::AUTHORIZATION, "Bearer schema-fixture")
        .header(header::CONTENT_TYPE, "application/json")
        .header("idempotency-key", "schema-operation")
        .body(Body::from(body))
        .unwrap()
}
async fn send(router: &Router, request: Request<Body>) -> Response {
    tokio::time::timeout(Duration::from_secs(3), router.clone().oneshot(request))
        .await
        .unwrap()
        .unwrap()
}
async fn json_body(response: Response, status: StatusCode, expected: u64) {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert!(response.headers().contains_key("x-request-id"));
    let value: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(value, json!({"value":expected}));
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .offline()
        .build(&schema())
        .unwrap();
    assert!(validator.is_valid(&value));
}
async fn problem(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let request_id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["status"], status.as_u16());
    assert_eq!(value["code"], code);
    assert_eq!(value["request_id"], request_id);
    assert!(!String::from_utf8_lossy(&bytes).contains("confidential_data"));
}

#[tokio::test]
async fn invalid_origin_is_rejected_before_cache_storage_and_corrected_origin_can_be_cached() {
    let valid = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("schema cache origin", FixtureVerifier::default())
        .route_with_traffic(
            endpoint(HttpMethod::Get, Access::Public),
            cached(HttpCacheScope::Public),
            {
                let valid = valid.clone();
                let calls = calls.clone();
                move || {
                    let valid = valid.clone();
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Json(if valid.load(Ordering::SeqCst) {
                            json!({"value":7})
                        } else {
                            json!({"value":0,"private":"origin_confidential_data"})
                        })
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let rejected = send(&router, get("GET", false)).await;
    assert_eq!(rejected.headers()[header::CACHE_CONTROL], "no-store");
    assert!(!rejected.headers().contains_key(header::ETAG));
    problem(
        rejected,
        StatusCode::INTERNAL_SERVER_ERROR,
        "response_contract_violation",
    )
    .await;
    valid.store(true, Ordering::SeqCst);
    let origin = send(&router, get("GET", false)).await;
    assert!(origin.headers().contains_key(header::ETAG));
    json_body(origin, StatusCode::OK, 7).await;
    json_body(send(&router, get("GET", false)).await, StatusCode::OK, 7).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the invalid origin must not occupy the cache"
    );
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn schema_compatible_cache_hits_head_and_304_still_require_fresh_authentication() {
    let verifier = FixtureVerifier::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("schema private cache", verifier.clone())
        .route_with_traffic(
            endpoint(HttpMethod::Get, Access::Authenticated),
            cached(HttpCacheScope::Principal),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"value":9}))
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let first = send(&router, get("GET", true)).await;
    let etag = first.headers()[header::ETAG].clone();
    json_body(first, StatusCode::OK, 9).await;
    json_body(send(&router, get("GET", true)).await, StatusCode::OK, 9).await;
    let head = send(&router, get("HEAD", true)).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert!(to_bytes(head.into_body(), 8192).await.unwrap().is_empty());
    let mut conditional = get("GET", true);
    conditional
        .headers_mut()
        .insert(header::IF_NONE_MATCH, etag.clone());
    let unchanged = send(&router, conditional).await;
    assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
    assert!(to_bytes(unchanged.into_body(), 8192)
        .await
        .unwrap()
        .is_empty());
    verifier.allow.store(false, Ordering::SeqCst);
    let mut denied = get("GET", true);
    denied.headers_mut().insert(header::IF_NONE_MATCH, etag);
    problem(
        send(&router, denied).await,
        StatusCode::UNAUTHORIZED,
        "authentication_required",
    )
    .await;
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 5);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_request_never_claims_idempotency_or_reaches_business_side_effects() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("schema before claim", FixtureVerifier::default())
        .route_with_traffic(
            endpoint(HttpMethod::Post, Access::Authenticated),
            idempotent(),
            {
                let calls = calls.clone();
                move |Json(body): Json<Value>| {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::CREATED, Json(body))
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let handle = running
        .traffic()
        .idempotency(HttpMethod::Post, "/orders")
        .unwrap();
    let key = handle
        .key(
            &TrustedScope::from_principal(&principal()).unwrap(),
            "schema-operation",
        )
        .unwrap();
    for (body, status, code) in [
        (
            "{\"value\":0}",
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        ("{", StatusCode::BAD_REQUEST, "invalid_json"),
    ] {
        problem(send(&router, post(body)).await, status, code).await;
        let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
        assert!(handle
            .engine()
            .inspect(&key, &budget)
            .await
            .unwrap()
            .is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
    // The same client key remains usable with a valid request because no claim
    // or fingerprint was created for either invalid request.
    json_body(
        send(&router, post("{\"value\":3}")).await,
        StatusCode::CREATED,
        3,
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn valid_replay_remains_schema_compatible_and_authentication_precedes_replay_and_parsing() {
    let verifier = FixtureVerifier::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("schema replay", verifier.clone())
        .route_with_traffic(
            endpoint(HttpMethod::Post, Access::Authenticated),
            idempotent(),
            {
                let calls = calls.clone();
                move |Json(body): Json<Value>| {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::CREATED, Json(body))
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    json_body(
        send(&router, post("{\"value\":5}")).await,
        StatusCode::CREATED,
        5,
    )
    .await;
    let replay = send(&router, post("{\"value\":5}")).await;
    assert_eq!(replay.headers()["idempotency-replayed"], "true");
    json_body(replay, StatusCode::CREATED, 5).await;
    verifier.allow.store(false, Ordering::SeqCst);
    // A malformed body must not replace authentication denial with schema or
    // fingerprint diagnostics, even when this identity already has a replay.
    problem(
        send(&router, post("{")).await,
        StatusCode::UNAUTHORIZED,
        "authentication_required",
    )
    .await;
    verifier.allow.store(true, Ordering::SeqCst);
    let replay = send(&router, post("{\"value\":5}")).await;
    assert_eq!(replay.headers()["idempotency-replayed"], "true");
    json_body(replay, StatusCode::CREATED, 5).await;
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 4);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn stored_cache_and_replay_from_an_older_contract_are_checked_without_dispatching_again() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("schema stale stored data", FixtureVerifier::default())
        .route_with_traffic(
            endpoint(HttpMethod::Get, Access::Authenticated),
            cached(HttpCacheScope::Principal),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"value":99}))
                    }
                }
            },
        )
        .route_with_traffic(
            endpoint(HttpMethod::Post, Access::Authenticated),
            idempotent(),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::CREATED, Json(json!({"value":99})))
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let scope = TrustedScope::from_principal(&principal()).unwrap();
    let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
    // Administrative engine handles intentionally do not enforce route schemas.
    // Seed stale data through those supported test-local interfaces to prove
    // validation applies to stored responses, not only the origin middleware.
    let cached_request = get("GET", true);
    let cache = running.traffic().http_cache("/data").unwrap();
    let cache_key = cache
        .key(
            &Method::GET,
            cached_request.uri(),
            cached_request.headers(),
            Some(&scope),
        )
        .unwrap();
    let seeded = cache
        .engine()
        .respond(
            &cache_key,
            &Method::GET,
            cached_request.headers(),
            &budget,
            async { Json(json!({"value":0,"private":"cache_confidential_data"})).into_response() },
        )
        .await
        .unwrap();
    assert_eq!(seeded.status(), StatusCode::OK);
    assert!(seeded.headers().contains_key(header::ETAG));
    let stale_etag = seeded.headers()[header::ETAG].clone();
    let rejected = send(&router, cached_request).await;
    assert_eq!(rejected.headers()[header::CACHE_CONTROL], "no-store");
    problem(
        rejected,
        StatusCode::INTERNAL_SERVER_ERROR,
        "response_contract_violation",
    )
    .await;

    // Conditional GET and HEAD still refer to the stored GET entity. Its
    // schema must be checked before the cache strips that entity from a 304
    // or HEAD response, and rejection must never retry the business handler.
    let mut conditional = get("GET", true);
    conditional
        .headers_mut()
        .insert(header::IF_NONE_MATCH, stale_etag.clone());
    problem(
        send(&router, conditional).await,
        StatusCode::INTERNAL_SERVER_ERROR,
        "response_contract_violation",
    )
    .await;
    for conditional in [false, true] {
        let mut request = get("HEAD", true);
        if conditional {
            request
                .headers_mut()
                .insert(header::IF_NONE_MATCH, stale_etag.clone());
        }
        let response = send(&router, request).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::ETAG));
        assert!(to_bytes(response.into_body(), 8192)
            .await
            .unwrap()
            .is_empty());
    }

    let replay_request = post("{\"value\":1}");
    let replay = running
        .traffic()
        .idempotency(HttpMethod::Post, "/orders")
        .unwrap();
    let replay_key = replay.key(&scope, "schema-operation").unwrap();
    let fingerprint = replay
        .engine()
        .fingerprint(
            replay_request.method(),
            replay_request.uri(),
            replay_request.headers(),
            b"{\"value\":1}",
        )
        .unwrap();
    let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
    let ClaimOutcome::Claimed(claim) = replay
        .engine()
        .begin(&replay_key, fingerprint, &budget)
        .await
        .unwrap()
    else {
        panic!("fresh fixture must claim");
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let stored = replay
        .engine()
        .capture_response(
            StatusCode::CREATED,
            &headers,
            b"{\"value\":0,\"private\":\"replay_confidential_data\"}",
        )
        .unwrap();
    replay
        .engine()
        .complete(claim, stored, &budget)
        .await
        .unwrap();
    let rejected = send(&router, replay_request).await;
    assert_eq!(rejected.headers()[header::CACHE_CONTROL], "no-store");
    problem(
        rejected,
        StatusCode::INTERNAL_SERVER_ERROR,
        "response_contract_violation",
    )
    .await;
    let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
    assert_eq!(
        replay
            .engine()
            .inspect(&replay_key, &budget)
            .await
            .unwrap()
            .unwrap()
            .state,
        InspectionState::Completed
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "invalid stored data must not trigger handler retries"
    );
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn validated_cache_hits_and_replays_keep_admission_until_the_returned_body_finishes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base(
        "schema stored response ownership",
        FixtureVerifier::default(),
    )
    .config(Config {
        max_concurrent_requests: 1,
        ..Config::default()
    })
    .route_with_traffic(
        endpoint(HttpMethod::Get, Access::Authenticated),
        cached(HttpCacheScope::Principal),
        {
            let calls = calls.clone();
            move || {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"value":7}))
                }
            }
        },
    )
    .route_with_traffic(
        endpoint(HttpMethod::Post, Access::Authenticated),
        idempotent(),
        {
            let calls = calls.clone();
            move |Json(value): Json<Value>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::CREATED, Json(value))
                }
            }
        },
    )
    .build()
    .await
    .unwrap();
    let router = running.router();
    json_body(send(&router, get("GET", true)).await, StatusCode::OK, 7).await;
    json_body(
        send(&router, post("{\"value\":7}")).await,
        StatusCode::CREATED,
        7,
    )
    .await;
    for replay in [false, true] {
        let response = if replay {
            send(&router, post("{\"value\":7}")).await
        } else {
            send(&router, get("GET", true)).await
        };
        if replay {
            assert_eq!(response.headers()["idempotency-replayed"], "true");
        } else {
            assert!(response.headers().contains_key(header::ETAG));
        }
        problem(
            send(&router, get("GET", true)).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "capacity_exceeded",
        )
        .await;
        json_body(
            response,
            if replay {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            7,
        )
        .await;
        json_body(send(&router, get("GET", true)).await, StatusCode::OK, 7).await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_idempotent_origin_retains_unknown_outcome_and_never_reexecutes_the_write() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = base("schema failed write result", FixtureVerifier::default())
        .route_with_traffic(
            endpoint(HttpMethod::Post, Access::Authenticated),
            idempotent(),
            {
                let calls = calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::CREATED, Json(json!({"value":0})))
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let rejected = send(&router, post("{\"value\":1}")).await;
    assert_eq!(rejected.headers()["idempotency-status"], "outcome-unknown");
    problem(
        rejected,
        StatusCode::INTERNAL_SERVER_ERROR,
        "response_contract_violation",
    )
    .await;
    let handle = running
        .traffic()
        .idempotency(HttpMethod::Post, "/orders")
        .unwrap();
    let key = handle
        .key(
            &TrustedScope::from_principal(&principal()).unwrap(),
            "schema-operation",
        )
        .unwrap();
    let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
    assert_eq!(
        handle
            .engine()
            .inspect(&key, &budget)
            .await
            .unwrap()
            .unwrap()
            .state,
        InspectionState::OutcomeUnknown
    );
    problem(
        send(&router, post("{\"value\":1}")).await,
        StatusCode::CONFLICT,
        "idempotency_outcome_unknown",
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[cfg(feature = "rate-limit")]
#[tokio::test]
async fn invalid_schema_charges_scoped_quota_once_and_never_claims_before_validation() {
    use apikit_rs::{
        rate_limit::RatePolicy,
        traffic::{KeyScope, RateRule},
    };

    let verifier = FixtureVerifier::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = idempotent().rate_limit(RateRule::new(
        CoordinationBackend::resource::<MemoryCoordinationStore>("coordination"),
        RatePolicy::new(2, Duration::from_secs(30)).unwrap(),
        KeyScope::Principal,
    ));
    let running = base("schema scoped quota", verifier.clone())
        .route_with_traffic(endpoint(HttpMethod::Post, Access::Authenticated), policy, {
            let calls = calls.clone();
            move |Json(body): Json<Value>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::CREATED, Json(body))
                }
            }
        })
        .build()
        .await
        .unwrap();
    let router = running.router();
    let handle = running
        .traffic()
        .idempotency(HttpMethod::Post, "/orders")
        .unwrap();
    let key = handle
        .key(
            &TrustedScope::from_principal(&principal()).unwrap(),
            "schema-operation",
        )
        .unwrap();

    // Failed authentication must precede both scoped charging and schema reads.
    verifier.allow.store(false, Ordering::SeqCst);
    problem(
        send(&router, post("{\"value\":0}")).await,
        StatusCode::UNAUTHORIZED,
        "authentication_required",
    )
    .await;
    verifier.allow.store(true, Ordering::SeqCst);
    problem(
        send(&router, post("{\"value\":0}")).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_failed",
    )
    .await;
    let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
    assert!(handle
        .engine()
        .inspect(&key, &budget)
        .await
        .unwrap()
        .is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // This is the second charged request. A second charge inside dispatch would
    // incorrectly reject it; the invalid schema request must have charged once.
    json_body(
        send(&router, post("{\"value\":6}")).await,
        StatusCode::CREATED,
        6,
    )
    .await;
    let limited = send(&router, post("{\"value\":6}")).await;
    let retry_after = limited.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!((1..=30).contains(&retry_after));
    assert_eq!(limited.headers()[header::CACHE_CONTROL], "no-store");
    assert!(!limited.headers().contains_key("idempotency-replayed"));
    problem(
        limited,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limit_exceeded",
    )
    .await;
    let budget = OperationBudget::standalone(Duration::from_secs(2)).unwrap();
    assert_eq!(
        handle
            .engine()
            .inspect(&key, &budget)
            .await
            .unwrap()
            .unwrap()
            .state,
        InspectionState::Completed
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(verifier.calls.load(Ordering::SeqCst), 4);
    drop(router);
    running.shutdown().await.unwrap();
}
