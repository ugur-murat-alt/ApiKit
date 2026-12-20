#![cfg(any(
    feature = "sqlite",
    feature = "postgres",
    feature = "mysql",
    feature = "cache-memory"
))]

use apikit_rs::core::{ResourceGraph, ResourceSpec};
use apikit_rs::integrations::OperationBudget;
use std::time::Duration;

fn budget() -> OperationBudget {
    OperationBudget::standalone(Duration::from_secs(5)).unwrap()
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_transaction_commit_rollback_capacity_and_closed_pool() {
    use apikit_rs::integrations::sql::*;
    use apikit_rs::{RequestCancellation, RequestContext};
    use std::time::Instant;

    assert!(
        validate_connection_budget(8, &[PoolBudget::default(), PoolBudget::default()]).is_err()
    );
    assert!(validate_connection_budget(8, &[PoolBudget::default()]).is_ok());
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("sqlite", Sqlite::in_memory()));
    let running = graph.start().await.unwrap();
    let pool = running
        .registry()
        .get::<sqlx::SqlitePool>("sqlite")
        .unwrap();
    sqlx::query("CREATE TABLE test_rows (id INTEGER NOT NULL)")
        .execute(pool.as_ref())
        .await
        .unwrap();
    let failed = transaction_sqlite(&pool, &budget(), |conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO test_rows VALUES (1)")
                .execute(conn)
                .await
                .map_err(|_| SqlError::Driver)?;
            Err::<(), _>(SqlError::Driver)
        })
    })
    .await;
    assert!(matches!(failed, Err(SqlError::Driver)));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM test_rows")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(count, 0);
    transaction_sqlite(&pool, &budget(), |conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO test_rows VALUES (2)")
                .execute(conn)
                .await
                .map_err(|_| SqlError::Driver)?;
            Ok(())
        })
    })
    .await
    .unwrap();
    let held = acquire_sqlite(&pool, &budget()).await.unwrap();
    let ctx = RequestContext {
        id: "test".into(),
        deadline: Instant::now() + Duration::from_millis(50),
    };
    let cancellation = RequestCancellation::new();
    let short = OperationBudget::from_request(&ctx, &cancellation);
    assert!(matches!(
        acquire_sqlite(&pool, &short).await,
        Err(SqlError::Budget(_))
    ));
    cancellation.cancel();
    assert!(matches!(
        acquire_sqlite(&pool, &short).await,
        Err(SqlError::Budget(_))
    ));
    drop(held);
    assert!(running.shutdown().await.is_empty());
    assert!(pool.is_closed());
    assert!(acquire_sqlite(&pool, &budget()).await.is_err());
}

#[cfg(all(feature = "sqlite", feature = "sql-migrate"))]
#[tokio::test]
async fn sqlite_explicit_migration_is_idempotent_and_not_automatic() {
    use apikit_rs::integrations::sql::*;
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
    assert!(sqlx::query("SELECT id FROM migrated_sample")
        .fetch_optional(pool.as_ref())
        .await
        .is_err());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/migrations");
    let migration = sqlx::migrate::Migrator::new(path.as_path()).await.unwrap();
    for _ in 0..2 {
        migrate_sqlite(
            &pool,
            &migration,
            MigrationApproval::reviewed_target_and_migrations(),
            &budget(),
        )
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO migrated_sample VALUES (7)")
        .execute(pool.as_ref())
        .await
        .unwrap();
    let id: i64 = sqlx::query_scalar("SELECT id FROM migrated_sample")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(id, 7);
    assert!(running.shutdown().await.is_empty());
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_service_transaction() {
    use apikit_rs::integrations::sql::*;
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "db",
        Postgres::from_env(
            "APIKIT_TEST_POSTGRES_URL",
            PoolBudget {
                max_connections: 1,
                ..Default::default()
            },
        )
        .allow_unencrypted_test_connection(),
    ));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::PgPool>("db").unwrap();
    sqlx::query("CREATE TEMP TABLE apikit_rows (id INTEGER NOT NULL)")
        .execute(pool.as_ref())
        .await
        .unwrap();
    let result = transaction_postgres(&pool, &budget(), |conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO apikit_rows VALUES (1)")
                .execute(conn)
                .await
                .map_err(|_| SqlError::Driver)?;
            Err::<(), _>(SqlError::Driver)
        })
    })
    .await;
    assert!(matches!(result, Err(SqlError::Driver)));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM apikit_rows")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(count, 0);
    transaction_postgres(&pool, &budget(), |conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO apikit_rows VALUES (2)")
                .execute(conn)
                .await
                .map_err(|_| SqlError::Driver)?;
            Ok(())
        })
    })
    .await
    .unwrap();
    let id: i32 = sqlx::query_scalar("SELECT id FROM apikit_rows")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(id, 2);
    let typed = transaction_postgres_typed(&pool, &budget(), |connection| {
        Box::pin(async move {
            sqlx::query("INSERT INTO apikit_rows VALUES (3)")
                .execute(connection)
                .await
                .map_err(|_| "database")?;
            Err::<(), _>("business_rejection")
        })
    })
    .await;
    assert!(matches!(
        typed,
        Err(TransactionError::Body("business_rejection"))
    ));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM apikit_rows")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert!(running.shutdown().await.is_empty());
    assert!(acquire_postgres(&pool, &budget()).await.is_err());
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires explicitly provisioned isolated MySQL service"]
async fn mysql_service_transaction() {
    use apikit_rs::integrations::sql::*;
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "db",
        Mysql::from_env(
            "APIKIT_TEST_MYSQL_URL",
            PoolBudget {
                max_connections: 1,
                ..Default::default()
            },
        )
        .allow_unencrypted_test_connection(),
    ));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::MySqlPool>("db").unwrap();
    sqlx::query("CREATE TEMPORARY TABLE apikit_rows (id INTEGER NOT NULL) ENGINE=InnoDB")
        .execute(pool.as_ref())
        .await
        .unwrap();
    let result = transaction_mysql(&pool, &budget(), |conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO apikit_rows VALUES (1)")
                .execute(conn)
                .await
                .map_err(|_| SqlError::Driver)?;
            Err::<(), _>(SqlError::Driver)
        })
    })
    .await;
    assert!(matches!(result, Err(SqlError::Driver)));
    let row: Option<i32> = sqlx::query_scalar("SELECT id FROM apikit_rows")
        .fetch_optional(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(row, None);
    transaction_mysql(&pool, &budget(), |conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO apikit_rows VALUES (2)")
                .execute(conn)
                .await
                .map_err(|_| SqlError::Driver)?;
            Ok(())
        })
    })
    .await
    .unwrap();
    let id: i32 = sqlx::query_scalar("SELECT id FROM apikit_rows")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(id, 2);
    let typed = transaction_mysql_typed(&pool, &budget(), |connection| {
        Box::pin(async move {
            sqlx::query("INSERT INTO apikit_rows VALUES (3)")
                .execute(connection)
                .await
                .map_err(|_| "database")?;
            Err::<(), _>("business_rejection")
        })
    })
    .await;
    assert!(matches!(
        typed,
        Err(TransactionError::Body("business_rejection"))
    ));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM apikit_rows")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert!(running.shutdown().await.is_empty());
    assert!(acquire_mysql(&pool, &budget()).await.is_err());
}

#[cfg(feature = "cache-memory")]
#[tokio::test]
async fn memory_cache_scope_serialization_invalidation_and_ttl() {
    use apikit_rs::integrations::{cache::*, memory::*};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "cache",
        MemoryCacheResource(MemoryCacheConfig {
            ttl: Duration::from_secs(2),
            ..Default::default()
        }),
    ));
    let running = graph.start().await.unwrap();
    let handle = running.registry().get::<MemoryCache>("cache").unwrap();
    let cache = CacheAside::new(handle.clone(), FailurePolicy::Strict, 16, 4).unwrap();
    let key = ScopedKey::principal("orders:v1", "tenant-a", "user-a", "7").unwrap();
    let other = ScopedKey::principal("orders:v1", "tenant-b", "user-a", "7").unwrap();
    let other_user = ScopedKey::principal("orders:v1", "tenant-a", "user-b", "7").unwrap();
    let loads = AtomicUsize::new(0);
    let load = || async {
        loads.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(20)).await;
        Ok(Arc::<[u8]>::from(&b"one"[..]))
    };
    let b = budget();
    let (one, two) = tokio::join!(
        cache.get_or_load(&key, &b, load()),
        cache.get_or_load(&key, &b, load())
    );
    assert_eq!(one.unwrap(), two.unwrap());
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    assert!(CacheStore::get(handle.as_ref(), &other)
        .await
        .unwrap()
        .is_none());
    assert!(CacheStore::get(handle.as_ref(), &other_user)
        .await
        .unwrap()
        .is_none());
    cache.invalidate(&key, &b).await.unwrap();
    assert!(CacheStore::get(handle.as_ref(), &key)
        .await
        .unwrap()
        .is_none());

    let (loaded, invalidated) = tokio::join!(cache.get_or_load(&key, &b, load()), async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        cache.invalidate(&key, &b).await
    });
    loaded.unwrap();
    invalidated.unwrap();
    assert!(CacheStore::get(handle.as_ref(), &key)
        .await
        .unwrap()
        .is_none());
    cache.get_or_load(&key, &budget(), load()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert!(CacheStore::get(handle.as_ref(), &key)
        .await
        .unwrap()
        .is_none());
    assert!(running.shutdown().await.is_empty());
    assert!(matches!(
        CacheStore::get(handle.as_ref(), &key).await,
        Err(CacheError::Closed)
    ));
}
