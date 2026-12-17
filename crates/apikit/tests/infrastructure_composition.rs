use apikit::{
    axum::{
        body::{to_bytes, Body},
        extract::State,
        http::{Request, StatusCode},
    },
    core::{
        identity::AuthorizationPolicy,
        metrics::{Metrics, OperationKind, OperationOutcome},
        resilience::{AttemptError, DependencyPolicy, OperationMode, ResilienceManager},
        OperationContext, ResourceKey,
    },
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, ApiError, AppState, Config, Endpoint, FromScope, HttpMethod, Infrastructure,
    RequestLimits, RoutePolicy,
};
use async_trait::async_trait;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt;

#[derive(Default)]
struct Provider {
    values: BTreeMap<String, String>,
    calls: AtomicUsize,
}

#[async_trait]
impl SecretProvider for Provider {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.values
            .get(reference.key())
            .cloned()
            .ok_or(SecretError::Missing)
            .and_then(SecretValue::new)
    }
}

fn endpoint(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
}

fn request(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn typed_state_lookup_keeps_native_handle_and_redacts_absent_or_wrong_types() {
    use apikit::core::{Registry, Resource, ResourceError};
    use serde_json::Value;
    const NUMBER: ResourceKey<u64> = ResourceKey::new("internal-resource-name");
    const WRONG: ResourceKey<String> = ResourceKey::new("internal-resource-name");
    const ABSENT: ResourceKey<u64> = ResourceKey::new("missing-internal-name");
    struct Number;
    #[async_trait]
    impl Resource for Number {
        type Handle = u64;
        async fn start(&self, _: &Registry) -> Result<u64, ResourceError> {
            Ok(7)
        }
        async fn stop(&self, _: Arc<u64>) -> Result<(), ResourceError> {
            Ok(())
        }
    }
    let running = Api::new("state lookup")
        .resource_key(&NUMBER, Number)
        .route(
            endpoint("/present"),
            |State(state): State<AppState>| async move {
                let handle = state.require(&NUMBER)?;
                assert!(Arc::ptr_eq(
                    &handle,
                    &NUMBER.require(state.resources()).unwrap()
                ));
                Ok::<_, ApiError>(apikit::axum::Json(*handle))
            },
        )
        .route(
            endpoint("/absent"),
            |State(state): State<AppState>| async move {
                state
                    .require(&ABSENT)
                    .map(|handle| apikit::axum::Json(*handle))
            },
        )
        .route(
            endpoint("/wrong"),
            |State(state): State<AppState>| async move {
                state
                    .require(&WRONG)
                    .map(|handle| apikit::axum::Json(handle.as_ref().clone()))
            },
        )
        .build()
        .await
        .unwrap();
    for (path, expected) in [
        ("/present", StatusCode::OK),
        ("/absent", StatusCode::INTERNAL_SERVER_ERROR),
        ("/wrong", StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let response = running.router().oneshot(request(path)).await.unwrap();
        assert_eq!(response.status(), expected);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        if expected == StatusCode::OK {
            assert_eq!(value, 7);
        } else {
            assert_eq!(value["code"], "internal_error");
            assert!(!String::from_utf8_lossy(&body).contains("internal-name"));
            assert!(!String::from_utf8_lossy(&body).contains("internal-resource-name"));
        }
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn minimal_composition_is_offline_without_optional_services_or_observation() {
    let provider = Arc::new(Provider::default());
    let erased: Arc<dyn SecretProvider> = provider.clone();
    let infrastructure = Infrastructure::new(erased.clone());
    assert!(Arc::ptr_eq(&erased, &infrastructure.secret_provider()));
    assert!(infrastructure.metrics().is_none());
    assert!(infrastructure
        .operation_metrics(OperationKind::Sql, "unused")
        .unwrap()
        .is_none());
    let api = infrastructure
        .api("minimal")
        .route(endpoint("/hello"), || async { "hello" });
    api.check().unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    let running = api.build().await.unwrap();
    assert!(running.resource_reports().is_empty());
    let response = running.router().oneshot(request("/hello")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
        b"hello"
    );
    running.shutdown().await.unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn inbound_and_explicit_resilience_use_the_same_catalog_and_native_owner() {
    const RESILIENCE: ResourceKey<ResilienceManager> = ResourceKey::new("resilience");
    let provider = Arc::new(Provider::default());
    let metrics = Metrics::new(16).unwrap();
    let infrastructure = Infrastructure::new(provider.clone()).with_metrics(metrics.clone());
    infrastructure
        .operation_metrics(OperationKind::Sql, "explicit-sql")
        .unwrap()
        .unwrap()
        .start()
        .finish(OperationOutcome::Success);
    let policies = BTreeMap::from([("storage".into(), DependencyPolicy::default())]);
    let attempts = Arc::new(AtomicUsize::new(0));
    let handler_attempts = attempts.clone();
    let running = infrastructure
        .api("observed")
        .resource_key(&RESILIENCE, infrastructure.resilience(policies).unwrap())
        .route(
            endpoint("/dependency"),
            move |State(state): State<AppState>,
                  FromScope(context): FromScope<OperationContext>| {
                let attempts = handler_attempts.clone();
                async move {
                    let manager = RESILIENCE.require(state.resources()).unwrap();
                    manager
                        .execute("storage", &context, OperationMode::Once, || async {
                            attempts.fetch_add(1, Ordering::SeqCst);
                            Err::<&'static str, _>(AttemptError::Transient)
                        })
                        .await
                        .map_err(ApiError::from)
                }
            },
        )
        .build()
        .await
        .unwrap();
    assert_eq!(running.resource_reports().len(), 1);
    assert_eq!(running.resource_reports()[0].name, RESILIENCE.name());
    let response = running
        .router()
        .oneshot(request("/dependency"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "composition must not infer retries"
    );
    let snapshot = metrics.snapshot();
    assert_eq!(
        snapshot
            .operations
            .iter()
            .filter(|value| value.kind == OperationKind::Resilience && value.name == "storage")
            .count(),
        1
    );
    let resilience = snapshot
        .operations
        .iter()
        .find(|value| value.kind == OperationKind::Resilience)
        .unwrap();
    assert_eq!(resilience.started, 1);
    assert_eq!(resilience.completed, 1);
    assert_eq!(resilience.active, 0);
    assert_eq!(
        snapshot
            .operations
            .iter()
            .filter(|value| value.kind == OperationKind::Inbound)
            .map(|value| value.completed)
            .sum::<u64>(),
        1
    );
    let sql = infrastructure
        .metrics()
        .unwrap()
        .snapshot()
        .operations
        .into_iter()
        .find(|value| value.name == "explicit-sql")
        .unwrap();
    assert_eq!(sql.outcome_count(OperationOutcome::Success), 1);
    running.shutdown().await.unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn reusable_route_policy_does_not_infer_access_or_allow_wider_limits() {
    let authorization =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    assert!(Api::new("public-policy")
        .route_with_policy(endpoint("/public"), &authorization, || async { "no" })
        .check()
        .is_err());
    assert!(Api::new("missing-authenticator")
        .route_with_policy(
            Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
            &authorization,
            || async { "no" }
        )
        .check()
        .is_err());
    let config = Config {
        request_timeout: Duration::from_secs(1),
        max_concurrent_requests: 2,
        max_body_bytes: 128,
    };
    for limits in [
        RequestLimits::new().timeout(Duration::from_secs(2)),
        RequestLimits::new().concurrency(3),
        RequestLimits::new().max_body_bytes(129),
    ] {
        assert!(Api::new("invalid-limit")
            .config(config.clone())
            .route_with_policy(
                endpoint("/limited"),
                &RoutePolicy::new().limits(limits),
                || async { "no" }
            )
            .check()
            .is_err());
    }
    let policy = RoutePolicy::new().limits(RequestLimits::new().concurrency(1).max_body_bytes(64));
    assert!(Api::new("restricted")
        .config(config)
        .route_with_policy(endpoint("/first"), &policy, || async { "first" })
        .route_with_policy(endpoint("/second"), &policy, || async { "second" })
        .check()
        .is_ok());
}

#[cfg(feature = "cache")]
mod cache {
    use super::*;
    use apikit::{
        core::{Registry, Resource, ResourceError, ResourceGraph},
        integrations::{
            cache::{CacheAside, CacheError, CacheLoadError, CacheStore, CacheValue, ScopedKey},
            OperationBudget,
        },
        CacheAsideConfig,
    };
    use std::sync::{atomic::AtomicBool, Mutex};

    struct Store {
        ttl: Duration,
        value: Mutex<Option<CacheValue>>,
        closed: AtomicBool,
    }

    #[async_trait]
    impl CacheStore for Store {
        fn ttl(&self) -> Duration {
            self.ttl
        }
        async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
            if self.closed.load(Ordering::SeqCst) {
                return Err(CacheError::Closed);
            }
            Ok(self.value.lock().unwrap().clone())
        }
        async fn put(&self, _: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
            if self.closed.load(Ordering::SeqCst) {
                return Err(CacheError::Closed);
            }
            *self.value.lock().unwrap() = Some(value);
            Ok(())
        }
        async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
            if self.closed.load(Ordering::SeqCst) {
                return Err(CacheError::Closed);
            }
            *self.value.lock().unwrap() = None;
            Ok(())
        }
    }

    struct StoreResource {
        ttl: Duration,
        starts: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Resource for StoreResource {
        type Handle = Store;
        async fn start(&self, _: &Registry) -> Result<Store, ResourceError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            Ok(Store {
                ttl: self.ttl,
                value: Mutex::new(None),
                closed: AtomicBool::new(false),
            })
        }
        async fn stop(&self, handle: Arc<Store>) -> Result<(), ResourceError> {
            handle.closed.store(true, Ordering::SeqCst);
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn composed_cache_uses_shared_metrics_and_closes_retained_handles() {
        const STORE: ResourceKey<Store> = ResourceKey::new("memory");
        const CACHE: ResourceKey<CacheAside> = ResourceKey::new("catalog");
        let metrics = Metrics::new(4).unwrap();
        let infrastructure =
            Infrastructure::new(Arc::new(Provider::default())).with_metrics(metrics.clone());
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let mut graph = ResourceGraph::default();
        // Consumer-first registration deliberately relies on the composed dependency.
        graph.add(
            infrastructure
                .cache_aside(&CACHE, &STORE, CacheAsideConfig::default())
                .unwrap(),
        );
        graph.add(STORE.spec(StoreResource {
            ttl: Duration::from_secs(30),
            starts: starts.clone(),
            stops: stops.clone(),
        }));
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        let running = graph.start().await.unwrap();
        let cache = CACHE.require(&running.registry()).unwrap();
        let store = STORE.require(&running.registry()).unwrap();
        let key = ScopedKey::tenant("catalog", "tenant-a", "1").unwrap();
        let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
        cache
            .get_or_try_load(&key, &budget, async {
                Ok::<_, ()>(Arc::from(&b"value"[..]))
            })
            .await
            .unwrap();
        assert_eq!(
            cache
                .get_or_load(&key, &budget, async { panic!("hit") })
                .await
                .unwrap()
                .as_ref(),
            b"value"
        );
        assert_eq!(metrics.snapshot().operations.len(), 1);
        assert_eq!(metrics.snapshot().operations[0].name, CACHE.name());
        assert_eq!(metrics.snapshot().operations[0].completed, 2);
        assert!(running.shutdown().await.is_empty());
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert!(store.closed.load(Ordering::SeqCst));
        assert!(matches!(
            cache
                .get_or_try_load::<_, ()>(&key, &budget, async { panic!("closed") })
                .await,
            Err(CacheLoadError::Cache(CacheError::Closed))
        ));
    }

    #[cfg(feature = "cache-layered")]
    #[tokio::test]
    async fn layered_composition_preserves_native_ttl_validation_and_rolls_back_stores() {
        use apikit::{core::LifecycleError, integrations::layered::LayeredCache};
        const L1: ResourceKey<Store> = ResourceKey::new("l1");
        const L2: ResourceKey<Store> = ResourceKey::new("l2");
        const LAYERED: ResourceKey<LayeredCache> = ResourceKey::new("layered");
        let infrastructure = Infrastructure::new(Arc::new(Provider::default()));
        for l1_ttl in [Duration::ZERO, Duration::from_secs(31)] {
            let starts = Arc::new(AtomicUsize::new(0));
            let stops = Arc::new(AtomicUsize::new(0));
            let mut graph = ResourceGraph::default();
            graph.add(infrastructure.layered_cache(&LAYERED, &L1, &L2));
            for (key, ttl) in [(&L1, l1_ttl), (&L2, Duration::from_secs(30))] {
                graph.add(key.spec(StoreResource {
                    ttl,
                    starts: starts.clone(),
                    stops: stops.clone(),
                }));
            }
            match graph.start().await {
                Err(LifecycleError::Startup { name, rollback }) => {
                    assert_eq!(name, LAYERED.name());
                    assert!(rollback.is_empty());
                }
                _ => panic!("invalid layered TTL must fail startup"),
            }
            assert_eq!(starts.load(Ordering::SeqCst), 2);
            assert_eq!(
                stops.load(Ordering::SeqCst),
                2,
                "successful dependencies must roll back"
            );
        }
    }

    #[cfg(feature = "cache-layered")]
    #[tokio::test]
    async fn layered_cache_and_singleflight_share_one_graph_and_invalidation() {
        use apikit::integrations::layered::LayeredCache;
        const L1: ResourceKey<Store> = ResourceKey::new("l1");
        const L2: ResourceKey<Store> = ResourceKey::new("l2");
        const LAYERED: ResourceKey<LayeredCache> = ResourceKey::new("layered");
        const CACHE: ResourceKey<CacheAside> = ResourceKey::new("catalog");
        let infrastructure = Infrastructure::new(Arc::new(Provider::default()));
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let mut graph = ResourceGraph::default();
        graph.add(
            infrastructure
                .cache_aside(&CACHE, &LAYERED, CacheAsideConfig::default())
                .unwrap(),
        );
        graph.add(infrastructure.layered_cache(&LAYERED, &L1, &L2));
        for (key, ttl) in [
            (&L1, Duration::from_secs(10)),
            (&L2, Duration::from_secs(30)),
        ] {
            graph.add(key.spec(StoreResource {
                ttl,
                starts: starts.clone(),
                stops: stops.clone(),
            }));
        }
        let running = graph.start().await.unwrap();
        let cache = CACHE.require(&running.registry()).unwrap();
        let l1 = L1.require(&running.registry()).unwrap();
        let l2 = L2.require(&running.registry()).unwrap();
        let key = ScopedKey::tenant("catalog", "tenant-a", "1").unwrap();
        let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
        cache
            .get_or_load(&key, &budget, async { Ok(Arc::from(&b"both-layers"[..])) })
            .await
            .unwrap();
        for store in [&l1, &l2] {
            assert_eq!(
                store.get(&key).await.unwrap().unwrap().as_ref(),
                b"both-layers"
            );
        }
        cache.invalidate(&key, &budget).await.unwrap();
        assert!(l1.get(&key).await.unwrap().is_none());
        assert!(l2.get(&key).await.unwrap().is_none());
        assert!(running.shutdown().await.is_empty());
        assert_eq!(stops.load(Ordering::SeqCst), 2);
        assert!(matches!(
            cache
                .get_or_load(&key, &budget, async { panic!("closed") })
                .await,
            Err(CacheError::Closed)
        ));
    }
}

#[cfg(feature = "auth-api-key")]
mod authentication {
    use super::*;
    use apikit::auth::{
        api_key::ApiKeyCredential, AuthenticationMethod, IssuerId, Permission, PrincipalContext,
        PrincipalId, SubjectId, TenantId,
    };

    #[tokio::test]
    async fn shared_provider_and_reused_policy_preserve_verified_permission_and_tenant_checks() {
        const ALLOWED: &str = "test-only-allowed-000000000000000000000000000";
        const DENIED: &str = "test-only-denied-11111111111111111111111111111";
        const UNSCOPED: &str = "test-only-unscoped-2222222222222222222222222";
        let provider = Arc::new(Provider {
            values: BTreeMap::from([
                ("allowed".into(), ALLOWED.into()),
                ("denied".into(), DENIED.into()),
                ("unscoped".into(), UNSCOPED.into()),
            ]),
            calls: AtomicUsize::new(0),
        });
        let infrastructure = Infrastructure::new(provider.clone());
        let credentials = [
            ("allowed", Some("tenant-a"), true),
            ("denied", Some("tenant-a"), false),
            ("unscoped", None, true),
        ]
        .into_iter()
        .map(|(subject, tenant, grant)| {
            let principal = PrincipalContext::from_verified(
                PrincipalId::new(
                    IssuerId::new("test-registry").unwrap(),
                    SubjectId::new(subject).unwrap(),
                ),
                tenant.map(|value| TenantId::new(value).unwrap()),
                [],
                grant.then(|| Permission::new("catalog:read").unwrap()),
                AuthenticationMethod::ApiKey,
                None,
            )
            .unwrap();
            ApiKeyCredential::new(
                SecretRef::parse(&format!("fixture:{subject}")).unwrap(),
                principal,
            )
        })
        .collect();
        let policy = RoutePolicy::new().authorization(
            AuthorizationPolicy::authenticated()
                .require_permission(Permission::new("catalog:read").unwrap())
                .require_tenant(),
        );
        let api =
            infrastructure
                .api("protected")
                .authenticator(infrastructure.api_keys("x-api-key", credentials).unwrap())
                .route_with_policy(
                    Endpoint::new(HttpMethod::Get, "/catalog", Access::Authenticated, 200),
                    &policy,
                    |apikit::axum::Extension(principal): apikit::axum::Extension<
                        PrincipalContext,
                    >| async move {
                        format!(
                            "{}:{}",
                            principal.subject().as_str(),
                            principal.tenant().unwrap().as_str()
                        )
                    },
                );
        api.check().unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
        let running = api.build().await.unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
        for (key, expected) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some(DENIED), StatusCode::FORBIDDEN),
            (Some(UNSCOPED), StatusCode::FORBIDDEN),
            (Some(ALLOWED), StatusCode::OK),
        ] {
            let mut request = Request::builder()
                .uri("/catalog")
                .header("x-tenant-id", "forged-tenant");
            if let Some(key) = key {
                request = request.header("x-api-key", key);
            }
            let response = running
                .router()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            let text = std::str::from_utf8(&body).unwrap();
            assert!(!text.contains(ALLOWED) && !text.contains(DENIED) && !text.contains(UNSCOPED));
            if expected == StatusCode::OK {
                assert_eq!(text, "allowed:tenant-a");
            }
        }
        assert!(provider.calls.load(Ordering::SeqCst) > 0);
        running.shutdown().await.unwrap();
    }
}
