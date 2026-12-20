#![cfg(any(feature = "sqlite", feature = "cache"))]

use apikit_rs::integrations::{OperationBudget, OperationError};
use apikit_rs::{RequestCancellation, RequestContext};
use std::time::{Duration, Instant};

fn request() -> RequestContext {
    RequestContext {
        id: "data-resilience".into(),
        deadline: Instant::now() + Duration::from_secs(5),
    }
}

#[tokio::test]
async fn adapter_budget_preserves_the_shared_context_and_cancellation() {
    let cancellation = RequestCancellation::new();
    let context = request().operation_context(&cancellation);
    let budget = OperationBudget::from_context(&context);
    let tightened = budget.tightened(Duration::ZERO);
    assert_eq!(tightened.check(), Err(OperationError::Deadline));
    assert!(budget.check().is_ok());
    assert!(context.check().is_ok());

    cancellation.cancel();
    assert_eq!(budget.check(), Err(OperationError::Cancelled));
    assert_eq!(tightened.check(), Err(OperationError::Cancelled));
    assert!(matches!(
        context.check(),
        Err(apikit_rs::core::OperationError::Cancelled)
    ));
}

#[tokio::test(start_paused = true)]
async fn adapter_budget_does_not_renew_an_existing_deadline() {
    let cancellation = RequestCancellation::new();
    let parent = request()
        .operation_context(&cancellation)
        .child(tokio::time::Instant::now() + Duration::from_millis(20));
    let budget = OperationBudget::from_context(&parent).tightened(Duration::from_secs(60));
    tokio::time::sleep_until(parent.deadline()).await;
    assert_eq!(budget.check(), Err(OperationError::Deadline));
    assert_eq!(budget.run(async { 7 }).await, Err(OperationError::Deadline));
}

#[tokio::test]
async fn adapter_budget_rejects_cancellation_during_a_ready_future() {
    let cancellation = RequestCancellation::new();
    let budget = OperationBudget::from_request(&request(), &cancellation);
    let result = budget
        .run(async {
            cancellation.cancel();
            7
        })
        .await;
    assert_eq!(result, Err(OperationError::Cancelled));
}

#[tokio::test(start_paused = true)]
async fn configured_secret_resolution_and_adapter_share_one_budget() {
    use apikit_rs::configuration::{ConfigurationManager, Profile};
    use apikit_rs::resilience::{AttemptError, OperationMode, ResilienceError, ResilienceManager};
    use apikit_rs::secrets::{resolve_secret, SecretError, SecretProvider, SecretRef, SecretValue};
    use async_trait::async_trait;

    struct TestProvider;

    #[async_trait]
    impl SecretProvider for TestProvider {
        async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            assert_eq!(reference.provider(), "local");
            assert_eq!(reference.key(), "database");
            tokio::time::sleep(Duration::from_millis(10)).await;
            SecretValue::new("test-only-connection-string".into())
        }
    }

    let settings = ConfigurationManager::load_with(
        Profile::Test,
        Some(
            br#"{"test": {
                "request_timeout_ms": 20,
                "dependencies": {"db": {"max_in_flight": 1}},
                "secrets": {"database": "local:database"}
            }}"#,
        ),
        |_| Ok(None),
    )
    .unwrap();
    let config = apikit_rs::Config::try_from(&settings).unwrap();
    let manager = ResilienceManager::new(settings.dependencies.clone()).unwrap();
    let start = tokio::time::Instant::now();
    let request = RequestContext {
        id: "configured-data".into(),
        deadline: (start + config.request_timeout).into_std(),
    };
    let context = request.operation_context(&RequestCancellation::new());
    let secret = resolve_secret(&TestProvider, &settings.secrets["database"], &context)
        .await
        .unwrap();
    assert_eq!(secret.expose(), "test-only-connection-string");
    assert!(!format!("{secret:?}").contains(secret.expose()));

    let budget = OperationBudget::from_context(&context);
    let result = manager
        .execute("db", &context, OperationMode::Once, || async {
            budget
                .run(std::future::pending::<()>())
                .await
                .map_err(|_| AttemptError::Permanent)
        })
        .await;
    assert_eq!(
        result,
        Err(ResilienceError::Operation(
            apikit_rs::core::OperationError::Deadline
        ))
    );
    // Provider resolution has already consumed half the request allowance;
    // the adapter must not receive a fresh 20 ms after secret resolution.
    assert!(start.elapsed() >= config.request_timeout);
    assert!(start.elapsed() < Duration::from_millis(25));
}

#[cfg(feature = "cache")]
mod cache {
    use super::*;
    use apikit_rs::integrations::cache::{
        CacheAside, CacheError, CacheStore, CacheValue, FailurePolicy, ScopedKey,
    };
    use async_trait::async_trait;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    struct CancellingHit(RequestCancellation);

    #[async_trait]
    impl CacheStore for CancellingHit {
        fn ttl(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
            self.0.cancel();
            Ok(Some(Arc::from(&b"cached"[..])))
        }

        async fn put(&self, _: &ScopedKey, _: CacheValue) -> Result<(), CacheError> {
            panic!("cancelled reads must not write")
        }

        async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn bypass_policy_does_not_turn_a_cancelled_cache_hit_into_success() {
        let cancellation = RequestCancellation::new();
        let context = request().operation_context(&cancellation);
        let budget = OperationBudget::from_context(&context);
        let cache = CacheAside::new(
            Arc::new(CancellingHit(cancellation)),
            FailurePolicy::BypassUnavailable,
            1,
            1,
        )
        .unwrap();
        let key = ScopedKey::principal("orders:v1", "tenant-a", "user-a", "7").unwrap();
        let loads = AtomicUsize::new(0);
        let result = cache
            .get_or_load(&key, &budget, async {
                loads.fetch_add(1, Ordering::SeqCst);
                Ok(Arc::from(&b"origin"[..]))
            })
            .await;
        assert!(matches!(
            result,
            Err(CacheError::Budget(OperationError::Cancelled))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }
}

#[cfg(all(feature = "sqlite", feature = "cache"))]
mod transaction {
    use super::*;
    use apikit_rs::core::{Registry, ResourceGraph, ResourceSpec};
    use apikit_rs::integrations::{
        cache::{CacheAside, CacheError, CacheStore, CacheValue, FailurePolicy, ScopedKey},
        sql::{acquire_sqlite, sqlx, transaction_sqlite, SqlError, Sqlite},
    };
    use apikit_rs::resilience::{
        AttemptError, DependencyPolicy, OperationMode, ResilienceError, ResilienceManager,
        ResilienceResource, RetryPolicy,
    };
    use async_trait::async_trait;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    struct UnavailableInvalidation;

    #[async_trait]
    impl CacheStore for UnavailableInvalidation {
        fn ttl(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
            Ok(None)
        }

        async fn put(&self, _: &ScopedKey, _: CacheValue) -> Result<(), CacheError> {
            Ok(())
        }

        async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
            Err(CacheError::Unavailable)
        }
    }

    fn manager(registry: &Registry) -> Arc<ResilienceManager> {
        registry.get::<ResilienceManager>("resilience").unwrap()
    }

    fn graph() -> ResourceGraph {
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
        let policies = [(
            "db".into(),
            DependencyPolicy {
                max_in_flight: 1,
                attempt_timeout_ms: 5_000,
                retry: RetryPolicy {
                    max_attempts: 3,
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into();
        graph.add(
            ResourceSpec::new("resilience", ResilienceResource::new(policies).unwrap())
                .depends_on("db"),
        );
        graph
    }

    #[tokio::test]
    async fn cache_invalidation_failure_does_not_replay_a_committed_once_transaction() {
        let running = graph().start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        let manager = manager(&running.registry());
        sqlx::query("CREATE TABLE changes (id INTEGER NOT NULL)")
            .execute(pool.as_ref())
            .await
            .unwrap();
        let cancellation = RequestCancellation::new();
        let context = request().operation_context(&cancellation);
        let budget = OperationBudget::from_context(&context);
        let cache = CacheAside::new(
            Arc::new(UnavailableInvalidation),
            FailurePolicy::BypassUnavailable,
            1,
            1,
        )
        .unwrap();
        let key = ScopedKey::tenant("orders:v1", "tenant-a", "7").unwrap();
        let calls = AtomicUsize::new(0);
        let result = manager
            .execute("db", &context, OperationMode::Once, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                transaction_sqlite(&pool, &budget, |connection| {
                    Box::pin(async move {
                        sqlx::query("INSERT INTO changes VALUES (1)")
                            .execute(connection)
                            .await
                            .map_err(|_| SqlError::Driver)?;
                        Ok(())
                    })
                })
                .await
                .map_err(|_| AttemptError::Permanent)?;
                // Invalidation failure cannot undo the committed write. Even
                // a transient classification must not replay a Once operation.
                cache
                    .invalidate(&key, &budget)
                    .await
                    .map_err(|_| AttemptError::Transient)
            })
            .await;
        assert_eq!(result, Err(ResilienceError::Transient));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM changes")
            .fetch_one(pool.as_ref())
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(manager.snapshot("db").unwrap().available_permits, 1);
        assert!(running.shutdown().await.is_empty());
        assert!(manager.snapshot("db").unwrap().closed);
        assert!(pool.is_closed());
    }

    #[tokio::test]
    async fn pool_wait_and_resilience_share_the_parent_deadline() {
        let running = graph().start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        let manager = manager(&running.registry());
        let held = pool.acquire().await.unwrap();
        let cancellation = RequestCancellation::new();
        let context = request()
            .operation_context(&cancellation)
            .child(tokio::time::Instant::now() + Duration::from_millis(20));
        let budget = OperationBudget::from_context(&context);
        let calls = AtomicUsize::new(0);
        let result = manager
            .execute("db", &context, OperationMode::Repeatable, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                acquire_sqlite(&pool, &budget)
                    .await
                    .map(|_| ())
                    .map_err(|_| AttemptError::Transient)
            })
            .await;
        assert_eq!(
            result,
            Err(ResilienceError::Operation(
                apikit_rs::core::OperationError::Deadline
            ))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(manager.snapshot("db").unwrap().available_permits, 1);
        drop(held);
        assert!(running.shutdown().await.is_empty());
    }
}
