#![cfg(all(
    feature = "cache-memory",
    any(
        feature = "rate-limit",
        feature = "idempotency",
        feature = "http-cache"
    )
))]

use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Request, StatusCode},
        response::Response,
        Router,
    },
    core::ResourceSpec,
    traffic::{TrafficConfig, TrafficPolicy, TrustedScope},
    Access, Api, ApiError, ApiResult, Authorizer, Config, Endpoint, HttpMethod,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt;

struct SwitchAuthorizer {
    allow: Arc<AtomicBool>,
    checks: Arc<AtomicUsize>,
}

#[async_trait]
impl Authorizer for SwitchAuthorizer {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        if self.allow.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "test_access_denied",
                "Access denied.",
            ))
        }
    }
}

fn authorizer() -> (SwitchAuthorizer, Arc<AtomicBool>, Arc<AtomicUsize>) {
    let allow = Arc::new(AtomicBool::new(true));
    let checks = Arc::new(AtomicUsize::new(0));
    (
        SwitchAuthorizer {
            allow: allow.clone(),
            checks: checks.clone(),
        },
        allow,
        checks,
    )
}

fn request(method: &str, path: &str, body: &'static str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::from(body))
        .unwrap()
}

/// This models a trusted in-process authentication adapter, not a wire header.
fn scoped(mut request: Request<Body>, tenant: &str, principal: &str) -> Request<Body> {
    request
        .extensions_mut()
        .insert(TrustedScope::from_verified_identity(tenant, principal).unwrap());
    request
}

async fn send(router: &Router, request: Request<Body>) -> Response {
    tokio::time::timeout(Duration::from_secs(3), router.clone().oneshot(request))
        .await
        .unwrap()
        .unwrap()
}

async fn problem(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let body = to_bytes(response.into_body(), 8192).await.unwrap();
    let data: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(data["status"], status.as_u16());
    assert_eq!(data["code"], code);
    assert_eq!(data["request_id"], id);
}

#[cfg(any(feature = "rate-limit", feature = "idempotency"))]
fn coordination_resource() -> ResourceSpec {
    use apikit_rs::integrations::{
        coordination::CoordinationConfig, memory_coordination::MemoryCoordinationResource,
    };
    ResourceSpec::new(
        "coordination",
        MemoryCoordinationResource(CoordinationConfig::default()),
    )
}

#[cfg(any(feature = "rate-limit", feature = "idempotency"))]
fn coordination_backend() -> apikit_rs::traffic::CoordinationBackend {
    apikit_rs::traffic::CoordinationBackend::resource::<
        apikit_rs::integrations::memory_coordination::MemoryCoordinationStore,
    >("coordination")
}

#[cfg(any(feature = "rate-limit", feature = "idempotency"))]
mod build_cleanup {
    use super::*;
    use apikit_rs::{
        core::{Registry, Resource, ResourceError},
        AppError,
    };
    use tokio::sync::Notify;

    /// Its registered name is valid, but its unit handle cannot satisfy a
    /// CoordinationBackend expecting MemoryCoordinationStore after startup.
    struct WrongTypedResource {
        starts: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
        stop_entered: Arc<Notify>,
        release_stop: Arc<Notify>,
        fail_stop: bool,
    }

    #[async_trait]
    impl Resource for WrongTypedResource {
        type Handle = ();

        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            self.stop_entered.notify_one();
            self.release_stop.notified().await;
            self.stops.fetch_add(1, Ordering::SeqCst);
            if self.fail_stop {
                Err(ResourceError)
            } else {
                Ok(())
            }
        }
    }

    #[cfg(feature = "rate-limit")]
    #[tokio::test]
    async fn post_start_global_backend_type_failure_waits_for_cleanup_before_returning() {
        use apikit_rs::{
            rate_limit::RatePolicy,
            traffic::{KeyScope, RateRule},
        };
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let stop_entered = Arc::new(Notify::new());
        let release_stop = Arc::new(Notify::new());
        let api = Api::new("typed traffic startup failure")
            .resource(ResourceSpec::new(
                "coordination",
                WrongTypedResource {
                    starts: starts.clone(),
                    stops: stops.clone(),
                    stop_entered: stop_entered.clone(),
                    release_stop: release_stop.clone(),
                    fail_stop: false,
                },
            ))
            .traffic(
                TrafficConfig::new("type-failure-v1").global_rate_limit(RateRule::new(
                    coordination_backend(),
                    RatePolicy::new(2, Duration::from_secs(30)).unwrap(),
                    KeyScope::Shared,
                )),
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/data", Access::Public, 200),
                || async { "never served" },
            );
        assert!(
            api.check().is_ok(),
            "resource type can only be resolved after startup"
        );
        let building = tokio::spawn(api.build());
        tokio::time::timeout(Duration::from_secs(2), stop_entered.notified())
            .await
            .unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(stops.load(Ordering::SeqCst), 0);
        assert!(
            !building.is_finished(),
            "build returned while its resource cleanup was still pending"
        );
        release_stop.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(2), building)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(AppError::Invalid(_))));
        assert_eq!(
            stops.load(Ordering::SeqCst),
            1,
            "cleanup must complete before the build error is returned"
        );
    }

    #[cfg(feature = "idempotency")]
    #[tokio::test]
    async fn post_start_endpoint_backend_failure_preserves_both_configuration_and_stop_errors() {
        use apikit_rs::{
            idempotency::IdempotencyPolicy,
            traffic::{IdempotencyRule, IdempotencyScope},
        };
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let release_stop = Arc::new(Notify::new());
        release_stop.notify_one();
        let api = Api::new("typed traffic cleanup failure")
            .resource(ResourceSpec::new(
                "coordination",
                WrongTypedResource {
                    starts: starts.clone(),
                    stops: stops.clone(),
                    stop_entered: Arc::new(Notify::new()),
                    release_stop,
                    fail_stop: true,
                },
            ))
            .traffic(TrafficConfig::new("cleanup-failure-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Post, "/orders", Access::Public, 201),
                TrafficPolicy::new().idempotency(IdempotencyRule::new(
                    coordination_backend(),
                    IdempotencyPolicy::default(),
                    IdempotencyScope::Principal,
                )),
                || async { StatusCode::CREATED },
            );
        assert!(api.check().is_ok());
        let result = tokio::time::timeout(Duration::from_secs(2), api.build())
            .await
            .unwrap();
        match result {
            Err(AppError::BuildCleanup { initial, cleanup }) => {
                assert!(matches!(*initial, AppError::Invalid(_)));
                match *cleanup {
                    AppError::Shutdown(failures) => {
                        assert_eq!(failures.len(), 1);
                        assert_eq!(failures[0].name, "coordination");
                        assert!(!failures[0].timed_out);
                    }
                    other => panic!("expected resource shutdown evidence, got {other:?}"),
                }
            }
            Err(other) => panic!("build lost its combined error evidence: {other:?}"),
            Ok(_) => panic!("wrong backend type must reject the build"),
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(stops.load(Ordering::SeqCst), 1);
    }
}

#[cfg(feature = "rate-limit")]
mod rates {
    use super::*;
    use apikit_rs::{
        rate_limit::RatePolicy,
        traffic::{KeyScope, RateRule},
        PolicyProfile,
    };

    fn rule(limit: u64, scope: KeyScope) -> RateRule {
        RateRule::new(
            coordination_backend(),
            RatePolicy::new(limit, Duration::from_millis(30_500)).unwrap(),
            scope,
        )
    }

    #[tokio::test]
    async fn global_ingress_quota_counts_unauthorized_attempts_and_returns_correlated_429() {
        let (auth, allow, checks) = authorizer();
        allow.store(false, Ordering::SeqCst);
        let running = Api::new("global ingress")
            .resource(coordination_resource())
            .authorizer(auth)
            .traffic(
                TrafficConfig::new("global-ingress-v1")
                    .global_rate_limit(rule(2, KeyScope::Shared)),
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/protected", Access::Authenticated, 200),
                || async { "never" },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        for _ in 0..2 {
            problem(
                send(&router, request("GET", "/protected", "")).await,
                StatusCode::UNAUTHORIZED,
                "test_access_denied",
            )
            .await;
        }
        let limited = send(&router, request("GET", "/protected", "")).await;
        assert_eq!(limited.headers()[header::RETRY_AFTER], "31");
        assert_eq!(limited.headers()[header::CACHE_CONTROL], "no-store");
        problem(
            limited,
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_exceeded",
        )
        .await;
        assert_eq!(checks.load(Ordering::SeqCst), 2);
        // Routing fallbacks share the same global ingress quota.
        assert_eq!(
            send(&router, request("GET", "/missing", "")).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn global_profile_and_endpoint_quotas_accumulate_without_replacing_parents() {
        let running = Api::new("quota hierarchy")
            .resource(coordination_resource())
            .policy(
                "shared",
                PolicyProfile::new(Access::Public, Duration::from_secs(2), 8),
            )
            .traffic(
                TrafficConfig::new("quota-hierarchy-v1")
                    .global_rate_limit(rule(6, KeyScope::Shared))
                    .policy_rate_limit("shared", rule(3, KeyScope::Shared)),
            )
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/one", Access::Public, 200).policy("shared"),
                TrafficPolicy::new().rate_limit(rule(1, KeyScope::Shared)),
                || async { "one" },
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/two", Access::Public, 200).policy("shared"),
                || async { "two" },
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/outside", Access::Public, 200),
                || async { "outside" },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        for (path, status) in [
            ("/one", StatusCode::OK),
            ("/one", StatusCode::TOO_MANY_REQUESTS),
            ("/two", StatusCode::OK),
            ("/two", StatusCode::TOO_MANY_REQUESTS),
            ("/outside", StatusCode::OK),
            ("/outside", StatusCode::OK),
            ("/outside", StatusCode::TOO_MANY_REQUESTS),
        ] {
            assert_eq!(
                send(&router, request("GET", path, "")).await.status(),
                status,
                "quota hierarchy at {path}"
            );
        }
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn principal_quota_is_shared_across_routes_but_isolated_by_trusted_tenant() {
        let (auth, _, _) = authorizer();
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("principal quotas")
            .resource(coordination_resource())
            .authorizer(auth)
            .traffic(
                TrafficConfig::new("principal-quota-v1")
                    .principal_rate_limit(rule(1, KeyScope::Principal)),
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/one", Access::Authenticated, 200),
                {
                    let calls = calls.clone();
                    move || {
                        let calls = calls.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            "one"
                        }
                    }
                },
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/two", Access::Authenticated, 200),
                {
                    let calls = calls.clone();
                    move || {
                        let calls = calls.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            "two"
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        assert_eq!(
            send(&router, scoped(request("GET", "/one", ""), "a", "u"))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            send(&router, scoped(request("GET", "/two", ""), "a", "u"))
                .await
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            send(&router, scoped(request("GET", "/two", ""), "b", "u"))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            send(&router, scoped(request("GET", "/two", ""), "a", "v"))
                .await
                .status(),
            StatusCode::OK
        );
        let mut forged = request("GET", "/two", "");
        forged
            .headers_mut()
            .insert("x-tenant-id", HeaderValue::from_static("a"));
        forged
            .headers_mut()
            .insert("x-principal-id", HeaderValue::from_static("new-user"));
        problem(
            send(&router, forged).await,
            StatusCode::UNAUTHORIZED,
            "trusted_scope_required",
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        drop(router);
        running.shutdown().await.unwrap();
    }
}

#[cfg(feature = "idempotency")]
mod idempotency {
    use super::*;
    use apikit_rs::{
        idempotency::IdempotencyPolicy,
        traffic::{IdempotencyRule, IdempotencyScope},
    };
    use tokio::sync::Notify;

    fn policy(settings: IdempotencyPolicy) -> TrafficPolicy {
        TrafficPolicy::new().idempotency(IdempotencyRule::new(
            coordination_backend(),
            settings,
            IdempotencyScope::Principal,
        ))
    }

    fn post(body: &'static str, tenant: &str, principal: &str) -> Request<Body> {
        let mut request = scoped(request("POST", "/orders", body), tenant, principal);
        request.headers_mut().insert(
            "idempotency-key",
            HeaderValue::from_static("client-operation-7"),
        );
        request
    }

    #[tokio::test]
    async fn duplicate_replay_and_fingerprint_conflict_never_bypass_authorization() {
        let (auth, allow, checks) = authorizer();
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let running = Api::new("idempotent orders")
            .resource(coordination_resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("idempotent-orders-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Post, "/orders", Access::Authenticated, 201),
                policy(IdempotencyPolicy::default()),
                {
                    let calls = calls.clone();
                    let entered = entered.clone();
                    let release = release.clone();
                    move |body: String| {
                        let calls = calls.clone();
                        let entered = entered.clone();
                        let release = release.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            entered.notify_one();
                            release.notified().await;
                            (StatusCode::CREATED, body)
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let first = tokio::spawn(router.clone().oneshot(post("order", "tenant", "user")));
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        let busy = send(&router, post("order", "tenant", "user")).await;
        assert_eq!(busy.headers()[header::RETRY_AFTER], "1");
        problem(busy, StatusCode::CONFLICT, "idempotency_in_progress").await;
        problem(
            send(&router, post("changed", "tenant", "user")).await,
            StatusCode::CONFLICT,
            "idempotency_fingerprint_conflict",
        )
        .await;
        release.notify_one();
        let original = tokio::time::timeout(Duration::from_secs(2), first)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(original.status(), StatusCode::CREATED);
        let original_id = original.headers()["x-request-id"].clone();
        drop(original);
        let replay = send(&router, post("order", "tenant", "user")).await;
        assert_eq!(replay.status(), StatusCode::CREATED);
        assert_eq!(replay.headers()["idempotency-replayed"], "true");
        assert_ne!(replay.headers()["x-request-id"], original_id);
        assert_eq!(
            to_bytes(replay.into_body(), 4096).await.unwrap().as_ref(),
            b"order"
        );
        allow.store(false, Ordering::SeqCst);
        problem(
            send(&router, post("order", "tenant", "user")).await,
            StatusCode::UNAUTHORIZED,
            "test_access_denied",
        )
        .await;
        assert_eq!(checks.load(Ordering::SeqCst), 5);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn scoped_replay_key_validation_and_body_limits_are_enforced_before_execution() {
        let (auth, _, _) = authorizer();
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("idempotency boundary")
            .resource(coordination_resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("idempotency-boundary-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Post, "/orders", Access::Authenticated, 201),
                policy(IdempotencyPolicy {
                    max_request_body_bytes: 4,
                    ..Default::default()
                }),
                {
                    let calls = calls.clone();
                    move || {
                        let calls = calls.clone();
                        async move {
                            let ordinal = calls.fetch_add(1, Ordering::SeqCst);
                            (StatusCode::CREATED, ordinal.to_string())
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        problem(
            send(&router, scoped(request("POST", "/orders", "ok"), "a", "u")).await,
            StatusCode::BAD_REQUEST,
            "idempotency_key_invalid",
        )
        .await;
        let mut duplicate_header = post("ok", "a", "u");
        duplicate_header
            .headers_mut()
            .append("idempotency-key", HeaderValue::from_static("another-key"));
        problem(
            send(&router, duplicate_header).await,
            StatusCode::BAD_REQUEST,
            "idempotency_key_invalid",
        )
        .await;
        let mut forged = request("POST", "/orders", "ok");
        forged.headers_mut().insert(
            "idempotency-key",
            HeaderValue::from_static("client-operation-7"),
        );
        forged
            .headers_mut()
            .insert("x-tenant-id", HeaderValue::from_static("a"));
        forged
            .headers_mut()
            .insert("x-user-id", HeaderValue::from_static("u"));
        problem(
            send(&router, forged).await,
            StatusCode::UNAUTHORIZED,
            "trusted_scope_required",
        )
        .await;
        problem(
            send(&router, post("oversized", "a", "u")).await,
            StatusCode::PAYLOAD_TOO_LARGE,
            "idempotency_request_too_large",
        )
        .await;
        for (tenant, principal) in [("a", "u"), ("b", "u"), ("a", "v")] {
            assert_eq!(
                send(&router, post("ok", tenant, principal)).await.status(),
                StatusCode::CREATED
            );
        }
        let replay = send(&router, post("ok", "a", "u")).await;
        assert_eq!(replay.headers()["idempotency-replayed"], "true");
        assert_eq!(
            to_bytes(replay.into_body(), 4096).await.unwrap().as_ref(),
            b"0"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn request_timeout_keeps_committed_effect_blocked_as_unknown() {
        let (auth, _, _) = authorizer();
        let effects = Arc::new(AtomicUsize::new(0));
        let running = Api::new("uncertain orders")
            .config(Config {
                request_timeout: Duration::from_millis(150),
                ..Default::default()
            })
            .resource(coordination_resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("uncertain-orders-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Post, "/orders", Access::Authenticated, 201),
                policy(IdempotencyPolicy {
                    processing_timeout: Duration::from_millis(20),
                    ..Default::default()
                }),
                {
                    let effects = effects.clone();
                    move || {
                        let effects = effects.clone();
                        async move {
                            effects.fetch_add(1, Ordering::SeqCst);
                            std::future::pending::<()>().await;
                            StatusCode::CREATED
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        problem(
            send(&router, post("order", "tenant", "user")).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "request_deadline_exceeded",
        )
        .await;
        let unknown = send(&router, post("order", "tenant", "user")).await;
        assert!(!unknown.headers().contains_key(header::RETRY_AFTER));
        problem(unknown, StatusCode::CONFLICT, "idempotency_outcome_unknown").await;
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        // The administrative handle derives exactly the dispatcher key. A
        // known origin result may be published after explicit reconciliation.
        let handle = running
            .traffic()
            .idempotency(HttpMethod::Post, "/orders")
            .unwrap();
        let scope = TrustedScope::from_verified_identity("tenant", "user").unwrap();
        let key = handle.key(&scope, "client-operation-7").unwrap();
        let budget =
            apikit_rs::integrations::OperationBudget::standalone(Duration::from_secs(2)).unwrap();
        let inspected = handle
            .engine()
            .inspect(&key, &budget)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            inspected.state,
            apikit_rs::idempotency::InspectionState::OutcomeUnknown
        );
        let known = handle
            .engine()
            .capture_response(
                StatusCode::CREATED,
                &HeaderMap::new(),
                b"verified committed result",
            )
            .unwrap();
        handle
            .engine()
            .reconcile(
                &key,
                &inspected.fence,
                apikit_rs::idempotency::ReconciledOutcome::Completed(known),
                &budget,
            )
            .await
            .unwrap();
        let reconciled = send(&router, post("order", "tenant", "user")).await;
        assert_eq!(reconciled.status(), StatusCode::CREATED);
        assert_eq!(reconciled.headers()["idempotency-replayed"], "true");
        assert_eq!(
            to_bytes(reconciled.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            b"verified committed result"
        );
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        drop(router);
        running.shutdown().await.unwrap();
    }
}

#[cfg(feature = "http-cache")]
mod cache {
    use super::*;
    use apikit_rs::{
        axum::{extract::Extension, response::IntoResponse},
        http_cache::{HttpCachePolicy, HttpCacheScope},
        integrations::memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        traffic::{CacheBackend, HttpCacheRule},
    };

    fn resource() -> ResourceSpec {
        ResourceSpec::new(
            "responses",
            MemoryCacheResource(MemoryCacheConfig::default()),
        )
    }

    fn policy(scope: HttpCacheScope) -> TrafficPolicy {
        TrafficPolicy::new().http_cache(HttpCacheRule::new(
            CacheBackend::resource::<MemoryCache>("responses"),
            HttpCachePolicy::new(scope, Duration::from_secs(30)),
        ))
    }

    #[tokio::test]
    async fn private_cache_hits_and_conditional_304_always_reauthorize_and_isolate_identity() {
        let (auth, allow, checks) = authorizer();
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("private responses")
            .resource(resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("private-responses-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/data", Access::Authenticated, 200),
                policy(HttpCacheScope::Principal),
                {
                    let calls = calls.clone();
                    move |Extension(scope): Extension<TrustedScope>| {
                        let calls = calls.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            format!("{}:{}", scope.tenant(), scope.principal().unwrap())
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let first = send(&router, scoped(request("GET", "/data", ""), "a", "u")).await;
        assert_eq!(first.status(), StatusCode::OK);
        assert!(first.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .starts_with("private"));
        let etag = first.headers()[header::ETAG].clone();
        let first_id = first.headers()["x-request-id"].clone();
        drop(first);
        let hit = send(&router, scoped(request("GET", "/data", ""), "a", "u")).await;
        assert_eq!(hit.status(), StatusCode::OK);
        assert_ne!(hit.headers()["x-request-id"], first_id);
        assert_eq!(
            to_bytes(hit.into_body(), 4096).await.unwrap().as_ref(),
            b"a:u"
        );
        let mut conditional = scoped(request("GET", "/data", ""), "a", "u");
        conditional
            .headers_mut()
            .insert(header::IF_NONE_MATCH, etag.clone());
        let not_modified = send(&router, conditional).await;
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(not_modified.headers()[header::ETAG], etag);
        assert!(to_bytes(not_modified.into_body(), 4096)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(checks.load(Ordering::SeqCst), 3);
        for (tenant, principal, expected) in [("b", "u", "b:u"), ("a", "v", "a:v")] {
            let response = send(
                &router,
                scoped(request("GET", "/data", ""), tenant, principal),
            )
            .await;
            assert_eq!(
                to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
                expected.as_bytes()
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        allow.store(false, Ordering::SeqCst);
        let mut denied = scoped(request("GET", "/data", ""), "a", "u");
        denied.headers_mut().insert(header::IF_NONE_MATCH, etag);
        problem(
            send(&router, denied).await,
            StatusCode::UNAUTHORIZED,
            "test_access_denied",
        )
        .await;
        assert_eq!(checks.load(Ordering::SeqCst), 6);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn private_cache_rejects_identity_headers_and_public_cache_cannot_protect_a_route() {
        let (auth, _, _) = authorizer();
        let api = Api::new("invalid public policy")
            .resource(resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("invalid-public-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/data", Access::Authenticated, 200),
                policy(HttpCacheScope::Public),
                || async { "secret" },
            );
        assert!(api.check().is_err());
        let (auth, _, _) = authorizer();
        let running = Api::new("private scope")
            .resource(resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("private-scope-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/data", Access::Authenticated, 200),
                policy(HttpCacheScope::Principal),
                || async { "secret" },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let mut forged = request("GET", "/data", "");
        forged
            .headers_mut()
            .insert("x-tenant-id", HeaderValue::from_static("a"));
        forged
            .headers_mut()
            .insert("x-principal-id", HeaderValue::from_static("u"));
        problem(
            send(&router, forged).await,
            StatusCode::UNAUTHORIZED,
            "trusted_scope_required",
        )
        .await;
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn managed_error_disguised_as_success_is_normalized_before_cache_admission() {
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("error cache boundary")
            .resource(resource())
            .traffic(TrafficConfig::new("error-cache-boundary-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/data", Access::Public, 200),
                policy(HttpCacheScope::Public),
                {
                    let calls = calls.clone();
                    move || {
                        let calls = calls.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            (
                                StatusCode::OK,
                                ApiError::new(
                                    StatusCode::FORBIDDEN,
                                    "private_details",
                                    "Private details must not be cached.",
                                ),
                            )
                                .into_response()
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        for _ in 0..2 {
            let response = send(&router, request("GET", "/data", "")).await;
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert!(!response.headers().contains_key(header::ETAG));
            let body = to_bytes(response.into_body(), 8192).await.unwrap();
            assert!(!String::from_utf8_lossy(&body).contains("private_details"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn runtime_cache_handle_invalidates_the_exact_trusted_variant() {
        let (auth, _, _) = authorizer();
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("cache invalidation handle")
            .resource(resource())
            .authorizer(auth)
            .traffic(TrafficConfig::new("cache-invalidation-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/data", Access::Authenticated, 200),
                policy(HttpCacheScope::Principal),
                {
                    let calls = calls.clone();
                    move || {
                        let calls = calls.clone();
                        async move { calls.fetch_add(1, Ordering::SeqCst).to_string() }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        for expected in [b"0", b"0"] {
            let response = send(&router, scoped(request("GET", "/data", ""), "a", "u")).await;
            assert_eq!(
                to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
                expected
            );
        }
        // A different scope has an independent cached response.
        let other = send(&router, scoped(request("GET", "/data", ""), "b", "u")).await;
        assert_eq!(
            to_bytes(other.into_body(), 4096).await.unwrap().as_ref(),
            b"1"
        );
        let handle = running.traffic().http_cache("/data").unwrap();
        let scope = TrustedScope::from_verified_identity("a", "u").unwrap();
        let key = handle
            .key(
                &apikit_rs::axum::http::Method::GET,
                &apikit_rs::axum::http::Uri::from_static("/data"),
                &HeaderMap::new(),
                Some(&scope),
            )
            .unwrap();
        let budget =
            apikit_rs::integrations::OperationBudget::standalone(Duration::from_secs(2)).unwrap();
        handle.engine().invalidate(&key, &budget).await.unwrap();
        let refreshed = send(&router, scoped(request("GET", "/data", ""), "a", "u")).await;
        assert_eq!(
            to_bytes(refreshed.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            b"2"
        );
        let unaffected = send(&router, scoped(request("GET", "/data", ""), "b", "u")).await;
        assert_eq!(
            to_bytes(unaffected.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            b"1"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn only_if_cached_never_executes_an_ineligible_body_or_identity_variant() {
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("only cached boundary")
            .resource(resource())
            .traffic(TrafficConfig::new("only-cached-v1"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/data", Access::Public, 200),
                policy(HttpCacheScope::Public),
                {
                    let calls = calls.clone();
                    move || {
                        let calls = calls.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            "public data"
                        }
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let mut body_bearing = request("GET", "/data", "has-body");
        body_bearing.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("only-if-cached"),
        );
        assert_eq!(
            send(&router, body_bearing).await.status(),
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            send(&router, request("GET", "/data", "")).await.status(),
            StatusCode::OK
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let mut identified = scoped(request("GET", "/data", ""), "tenant", "user");
        identified.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("only-if-cached"),
        );
        assert_eq!(
            send(&router, identified).await.status(),
            StatusCode::GATEWAY_TIMEOUT
        );
        let mut anonymous = request("GET", "/data", "");
        anonymous.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("only-if-cached"),
        );
        assert_eq!(send(&router, anonymous).await.status(), StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(router);
        running.shutdown().await.unwrap();
    }
}
