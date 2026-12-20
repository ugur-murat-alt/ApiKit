#[cfg(feature = "cache")]
mod cache {
    use apikit_rs::{
        core::metrics::{CacheEvent, Metrics, OperationKind, OperationOutcome},
        integrations::{
            cache::{CacheAside, CacheError, CacheStore, CacheValue, FailurePolicy, ScopedKey},
            OperationBudget, OperationError,
        },
        RequestCancellation,
    };
    use async_trait::async_trait;
    use futures_util::poll;
    use std::{
        future::pending,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    #[derive(Default)]
    pub(super) struct Store(Mutex<Option<CacheValue>>);

    #[async_trait]
    impl CacheStore for Store {
        fn ttl(&self) -> Duration {
            Duration::from_secs(60)
        }
        async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
            Ok(self.0.lock().unwrap().clone())
        }
        async fn put(&self, _: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
            *self.0.lock().unwrap() = Some(value);
            Ok(())
        }
        async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[tokio::test]
    async fn cache_events_and_drop_accounting_use_one_finite_series() {
        let metrics = Metrics::new(1).unwrap();
        let observed = metrics.operation(OperationKind::Cache, "orders").unwrap();
        let cache = CacheAside::new(Arc::new(Store::default()), FailurePolicy::Strict, 1, 1)
            .unwrap()
            .with_metrics(observed.clone())
            .unwrap();
        let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
        let key =
            ScopedKey::principal("orders", "private-tenant", "private-principal", "7").unwrap();
        let value: CacheValue = Arc::from(&b"result"[..]);
        assert_eq!(
            cache
                .get_or_load(&key, &budget, async { Ok(value.clone()) })
                .await
                .unwrap(),
            value
        );
        assert_eq!(
            cache
                .get_or_load(&key, &budget, async { panic!("hit must not load") })
                .await
                .unwrap(),
            value
        );
        cache.invalidate(&key, &budget).await.unwrap();
        assert!(matches!(
            cache
                .get_or_load(&key, &budget, async { Err(CacheError::Load) })
                .await,
            Err(CacheError::Load)
        ));

        let mut held =
            Box::pin(cache.get_or_load(&key, &budget, pending::<Result<CacheValue, CacheError>>()));
        assert!(poll!(&mut held).is_pending());
        assert_eq!(observed.snapshot().active, 1);
        assert!(matches!(
            cache
                .get_or_load(&key, &budget, async { panic!("rejected load") })
                .await,
            Err(CacheError::Capacity)
        ));
        drop(held);
        let cancelled = RequestCancellation::new();
        cancelled.cancel();
        let cancelled = OperationBudget::new(Instant::now() + Duration::from_secs(5), cancelled);
        assert!(matches!(
            cache
                .get_or_load(&key, &cancelled, async { panic!("cancelled load") })
                .await,
            Err(CacheError::Budget(OperationError::Cancelled))
        ));

        let snapshot = observed.snapshot();
        assert_eq!(snapshot.started, 7);
        assert_eq!(snapshot.completed, 7);
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.cache_events[CacheEvent::Hit as usize], 1);
        assert_eq!(snapshot.cache_events[CacheEvent::Miss as usize], 3);
        assert_eq!(snapshot.cache_events[CacheEvent::Stored as usize], 1);
        assert_eq!(snapshot.cache_events[CacheEvent::Invalidated as usize], 1);
        assert_eq!(snapshot.cache_events[CacheEvent::LoadFailure as usize], 1);
        assert_eq!(
            snapshot.cache_events[CacheEvent::CapacityRejected as usize],
            1
        );
        assert_eq!(snapshot.outcomes[OperationOutcome::Success as usize], 3);
        assert_eq!(snapshot.outcomes[OperationOutcome::Failure as usize], 1);
        assert_eq!(snapshot.outcomes[OperationOutcome::Rejected as usize], 1);
        assert_eq!(snapshot.outcomes[OperationOutcome::Cancelled as usize], 2);
        let encoded = serde_json::to_string(&metrics.snapshot()).unwrap();
        assert!(!encoded.contains("private-tenant"));
        assert!(!encoded.contains("private-principal"));
        assert_eq!(metrics.snapshot().operations.len(), 1);
    }

    #[tokio::test]
    async fn observed_ready_loader_cancellation_cannot_become_a_stored_success() {
        let metrics = Metrics::new(1).unwrap();
        let observed = metrics.operation(OperationKind::Cache, "orders").unwrap();
        let store = Arc::new(Store::default());
        let cache = CacheAside::new(store.clone(), FailurePolicy::BypassUnavailable, 1, 1)
            .unwrap()
            .with_metrics(observed.clone())
            .unwrap();
        let cancellation = RequestCancellation::new();
        let budget = OperationBudget::new(
            Instant::now() + Duration::from_secs(5),
            cancellation.clone(),
        );
        let key = ScopedKey::public("orders", "1").unwrap();
        assert!(matches!(
            cache
                .get_or_load(&key, &budget, async {
                    cancellation.cancel();
                    Ok(Arc::from(&b"not-stored"[..]))
                })
                .await,
            Err(CacheError::Budget(OperationError::Cancelled))
        ));
        assert!(store.0.lock().unwrap().is_none());
        let snapshot = observed.snapshot();
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.outcomes[OperationOutcome::Cancelled as usize], 1);
        assert_eq!(snapshot.cache_events[CacheEvent::Stored as usize], 0);
    }

    #[tokio::test(start_paused = true)]
    async fn cache_and_resilience_observation_share_the_consumed_operation_deadline() {
        use apikit_rs::{
            core::{CancellationToken, OperationContext},
            resilience::{DependencyPolicy, OperationMode, ResilienceError, ResilienceManager},
        };
        use std::collections::BTreeMap;

        let metrics = Metrics::new(2).unwrap();
        let cache_metric = metrics.operation(OperationKind::Cache, "orders").unwrap();
        let cache = CacheAside::new(Arc::new(Store::default()), FailurePolicy::Strict, 1, 1)
            .unwrap()
            .with_metrics(cache_metric.clone())
            .unwrap();
        let manager = ResilienceManager::new(BTreeMap::from([(
            "storage".into(),
            DependencyPolicy::default(),
        )]))
        .unwrap()
        .with_metrics(&metrics)
        .unwrap();
        let start = tokio::time::Instant::now();
        let context =
            OperationContext::new(start + Duration::from_millis(20), CancellationToken::new());
        tokio::time::sleep(Duration::from_millis(10)).await;
        let budget = OperationBudget::from_context(&context).tightened(Duration::from_secs(60));
        let key = ScopedKey::public("orders", "1").unwrap();
        let result = manager
            .execute("storage", &context, OperationMode::Once, || async {
                cache
                    .get_or_load(&key, &budget, pending::<Result<CacheValue, CacheError>>())
                    .await
                    .map(|_| ())
                    .map_err(|_| apikit_rs::resilience::AttemptError::Permanent)
            })
            .await;
        assert!(matches!(
            result,
            Err(ResilienceError::Operation(
                apikit_rs::core::OperationError::Deadline
            ))
        ));
        assert_eq!(start.elapsed(), Duration::from_millis(20));
        assert_eq!(cache_metric.snapshot().active, 0);
        assert_eq!(cache_metric.snapshot().completed, 1);
        let resilience = metrics
            .operation(OperationKind::Resilience, "storage")
            .unwrap()
            .snapshot();
        assert_eq!(resilience.outcomes[OperationOutcome::Deadline as usize], 1);
        assert_eq!(resilience.active, 0);
    }

    #[test]
    fn cache_rejects_a_mismatched_observation_kind() {
        let metrics = Metrics::new(1).unwrap();
        let sql = metrics.operation(OperationKind::Sql, "db").unwrap();
        assert!(
            CacheAside::new(Arc::new(Store::default()), FailurePolicy::Strict, 1, 1)
                .unwrap()
                .with_metrics(sql)
                .is_err()
        );
    }
}

#[cfg(feature = "http-cache")]
mod http_cache {
    use apikit_rs::{
        axum::{
            body::Body,
            http::{header, HeaderMap, HeaderValue, Method, StatusCode},
            response::Response,
        },
        core::metrics::{CacheEvent, Metrics, OperationKind, OperationOutcome},
        http_cache::{HttpCache, HttpCachePolicy, HttpCacheScope},
        integrations::{cache::ScopedKey, OperationBudget},
    };
    use std::{sync::Arc, time::Duration};

    #[tokio::test]
    async fn normal_http_bypass_and_head_miss_are_not_cache_load_failures() {
        let metrics = Metrics::new(1).unwrap();
        let observed = metrics
            .operation(OperationKind::Cache, "http orders")
            .unwrap();
        let cache = HttpCache::new(
            Arc::new(super::cache::Store::default()),
            HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30)),
        )
        .unwrap()
        .with_metrics(observed.clone())
        .unwrap();
        let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
        let key = ScopedKey::public("http-orders", "variant").unwrap();
        let headers = HeaderMap::new();
        let response = cache
            .respond(&key, &Method::GET, &headers, &budget, async {
                let mut response = Response::new(Body::from("private"));
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            })
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            cache
                .respond(&key, &Method::HEAD, &headers, &budget, async {
                    Response::new(Body::empty())
                })
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let mut only_cached = HeaderMap::new();
        only_cached.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("only-if-cached"),
        );
        assert_eq!(
            cache
                .respond(&key, &Method::GET, &only_cached, &budget, async {
                    panic!("cache-only miss cannot call origin")
                })
                .await
                .unwrap()
                .status(),
            StatusCode::GATEWAY_TIMEOUT
        );
        let snapshot = observed.snapshot();
        assert_eq!(snapshot.started, 3);
        assert_eq!(snapshot.completed, 3);
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.outcomes[OperationOutcome::Success as usize], 3);
        assert_eq!(snapshot.cache_events[CacheEvent::Miss as usize], 3);
        assert_eq!(snapshot.cache_events[CacheEvent::Stored as usize], 0);
        assert_eq!(snapshot.cache_events[CacheEvent::LoadFailure as usize], 0);
        assert_eq!(snapshot.errors, 0);
    }
}

#[cfg(feature = "sqlite")]
mod sql {
    use apikit_rs::{
        core::{
            metrics::{Metrics, OperationKind, OperationOutcome},
            ResourceGraph, ResourceSpec,
        },
        integrations::{
            sql::{acquire_sqlite, sqlx, transaction_sqlite, SqlError, Sqlite},
            OperationBudget, OperationError,
        },
        RequestCancellation,
    };
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn native_sql_helpers_observe_pool_and_shared_budget_outcomes() {
        let metrics = Metrics::new(2).unwrap();
        let observed = metrics.operation(OperationKind::Sql, "db").unwrap();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
        let running = graph.start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        let cancellation = RequestCancellation::new();
        let budget = OperationBudget::new(
            Instant::now() + Duration::from_secs(5),
            cancellation.clone(),
        )
        .with_sql_metrics(observed.clone())
        .unwrap();
        let connection = acquire_sqlite(&pool, &budget).await.unwrap();
        let sample = observed.snapshot().pool.unwrap();
        assert_eq!(sample.capacity, 1);
        assert_eq!(sample.connections, 1);
        assert_eq!(sample.idle, 0);
        assert_eq!(sample.waiting, None);
        let expired = budget.tightened(Duration::ZERO);
        assert!(matches!(
            acquire_sqlite(&pool, &expired).await,
            Err(SqlError::Budget(OperationError::Deadline))
        ));
        drop(connection);
        assert_eq!(
            transaction_sqlite(&pool, &budget, |_| Box::pin(async { Ok(42) }))
                .await
                .unwrap(),
            42
        );
        assert!(matches!(
            transaction_sqlite(&pool, &budget, |_| Box::pin(async {
                Err::<(), _>(SqlError::Driver)
            }))
            .await,
            Err(SqlError::Driver)
        ));
        cancellation.cancel();
        assert!(matches!(
            acquire_sqlite(&pool, &budget).await,
            Err(SqlError::Budget(OperationError::Cancelled))
        ));
        let snapshot = observed.snapshot();
        assert_eq!(snapshot.started, 5);
        assert_eq!(snapshot.completed, 5);
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.outcomes[OperationOutcome::Success as usize], 2);
        assert_eq!(snapshot.outcomes[OperationOutcome::Failure as usize], 1);
        assert_eq!(snapshot.outcomes[OperationOutcome::Deadline as usize], 1);
        assert_eq!(snapshot.outcomes[OperationOutcome::Cancelled as usize], 1);
        let cache = metrics.operation(OperationKind::Cache, "orders").unwrap();
        assert!(budget.with_sql_metrics(cache).is_err());
        assert!(running.shutdown().await.is_empty());
    }
}
