#![cfg(feature = "sqlite")]

use apikit_rs::{
    core::{
        metrics::{Metrics, OperationKind, OperationOutcome},
        ResourceGraph, ResourceSpec,
    },
    integrations::{sql::*, OperationBudget, OperationError},
    RequestCancellation,
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

fn budget() -> OperationBudget {
    OperationBudget::standalone(Duration::from_secs(5)).unwrap()
}

// The callback error need not implement Error, Display, Debug or Clone.
struct Rejected(String);

#[tokio::test]
async fn typed_business_error_rolls_back_and_diagnostics_hide_payload() {
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
    sqlx::query("CREATE TABLE entries (id INTEGER NOT NULL)")
        .execute(pool.as_ref())
        .await
        .unwrap();
    let result = transaction_sqlite_typed(&pool, &budget(), |connection| {
        Box::pin(async move {
            sqlx::query("INSERT INTO entries VALUES (1)")
                .execute(connection)
                .await
                .map_err(|_| Rejected("database".into()))?;
            Err::<(), _>(Rejected("private-business-detail".into()))
        })
    })
    .await;
    let error = result.unwrap_err();
    assert!(!format!("{error:?} {error}").contains("private-business-detail"));
    assert!(std::error::Error::source(&error).is_none());
    assert!(
        matches!(error, TransactionError::Body(Rejected(value)) if value == "private-business-detail")
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM entries")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(count, 0);

    let committed = transaction_sqlite_typed(&pool, &budget(), |connection| {
        Box::pin(async move {
            sqlx::query("INSERT INTO entries VALUES (2)")
                .execute(connection)
                .await
                .map_err(|_| Rejected("database".into()))?;
            Ok::<_, Rejected>(2)
        })
    })
    .await
    .unwrap();
    assert_eq!(committed, 2);
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test]
async fn cancelled_rollback_overrides_business_error_and_precancelled_body_never_runs() {
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
    let cancellation = RequestCancellation::new();
    let operation = OperationBudget::new(
        Instant::now() + Duration::from_secs(5),
        cancellation.clone(),
    );
    let result = transaction_sqlite_typed(&pool, &operation, move |_| {
        Box::pin(async move {
            cancellation.cancel();
            Err::<(), _>(Rejected("rejected".into()))
        })
    })
    .await;
    assert!(matches!(
        result,
        Err(TransactionError::Sql(SqlError::RollbackUnconfirmed))
    ));
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let result = transaction_sqlite_typed(&pool, &operation, move |_| {
        Box::pin(async move {
            observed.fetch_add(1, Ordering::SeqCst);
            Ok::<_, Rejected>(())
        })
    })
    .await;
    assert!(matches!(
        result,
        Err(TransactionError::Sql(SqlError::Budget(
            OperationError::Cancelled
        )))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test]
async fn failed_commit_is_unknown_and_transaction_body_is_never_repeated() {
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
    sqlx::query("CREATE TABLE parent (id INTEGER PRIMARY KEY)")
        .execute(pool.as_ref())
        .await
        .unwrap();
    sqlx::query("CREATE TABLE child (parent_id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED)")
        .execute(pool.as_ref()).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let result = transaction_sqlite_typed(&pool, &budget(), move |connection| {
        Box::pin(async move {
            observed.fetch_add(1, Ordering::SeqCst);
            // The deferred check fails during COMMIT, after the body succeeded.
            sqlx::query("INSERT INTO child VALUES (7)")
                .execute(connection)
                .await
                .map_err(|_| Rejected("database".into()))?;
            Ok::<_, Rejected>(())
        })
    })
    .await;
    assert!(matches!(
        result,
        Err(TransactionError::Sql(SqlError::CommitOutcomeUnknown))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test]
async fn native_hook_executes_without_overriding_pool_budget_or_memory_lifetime() {
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "db",
        Sqlite::in_memory().with_pool_options(|options| {
            options
                .max_connections(64)
                .min_connections(32)
                .acquire_timeout(Duration::from_secs(60))
                .idle_timeout(Some(Duration::from_millis(1)))
                .max_lifetime(Some(Duration::from_millis(1)))
                .after_connect(|connection, _| {
                    Box::pin(async move {
                        sqlx::query("PRAGMA user_version = 7")
                            .execute(connection)
                            .await?;
                        Ok(())
                    })
                })
        }),
    ));
    graph.add(ResourceSpec::new(
        "evicting-db",
        Sqlite::new(
            sqlx::sqlite::SqliteConnectOptions::new().in_memory(true),
            PoolBudget::default(),
        )
        .with_pool_options(|options| options.max_lifetime(Some(Duration::from_secs(90)))),
    ));
    let running = graph.start().await.unwrap();
    let evicting = running
        .registry()
        .get::<sqlx::SqlitePool>("evicting-db")
        .unwrap();
    assert_eq!(
        evicting.options().get_max_lifetime(),
        Some(Duration::from_secs(90))
    );
    let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
    assert_eq!(pool.options().get_max_connections(), 1);
    assert_eq!(pool.options().get_min_connections(), 1);
    assert_eq!(pool.options().get_acquire_timeout(), Duration::from_secs(3));
    assert_eq!(pool.options().get_idle_timeout(), None);
    assert_eq!(pool.options().get_max_lifetime(), None);
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
    assert_eq!(version, 7);
    assert!(running.shutdown().await.is_empty());
    assert!(pool.is_closed());
}

#[tokio::test]
async fn legacy_callback_budget_error_retains_observation_classification() {
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
    let metrics = Metrics::new(1).unwrap();
    let sql = metrics.operation(OperationKind::Sql, "database").unwrap();
    let budget = budget().with_sql_metrics(sql.clone()).unwrap();
    let result = transaction_sqlite(&pool, &budget, |_| {
        Box::pin(async { Err::<(), _>(SqlError::Budget(OperationError::Deadline)) })
    })
    .await;
    assert!(matches!(
        result,
        Err(SqlError::Budget(OperationError::Deadline))
    ));
    assert_eq!(
        sql.snapshot().outcomes[OperationOutcome::Deadline as usize],
        1
    );
    assert_eq!(sql.snapshot().started, 1);
    assert!(running.shutdown().await.is_empty());
}
