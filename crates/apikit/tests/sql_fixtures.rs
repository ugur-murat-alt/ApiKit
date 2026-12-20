#![cfg(feature = "postgres")]

use apikit_rs::{
    core::{Registry, Resource, ResourceError, ResourceGraph, ResourceSpec},
    integrations::{
        fixtures::{DisposableScope, PostgresFixture, PostgresFixtureHandle},
        sql::{sqlx, PoolBudget, Postgres},
    },
};
use async_trait::async_trait;
use std::{sync::Arc, time::Duration};

struct LazyPool(sqlx::PgPool);

#[async_trait]
impl Resource for LazyPool {
    type Handle = sqlx::PgPool;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(self.0.clone())
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.close().await;
        Ok(())
    }
}

#[tokio::test]
async fn disposable_fixture_refuses_missing_opt_in_and_remote_native_pool_without_io() {
    for (host, acknowledge) in [("127.0.0.1", false), ("db.example.invalid", true)] {
        let options = sqlx::postgres::PgConnectOptions::new().host(host);
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(options);
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", LazyPool(pool.clone())));
        let mut fixture = PostgresFixture::new("db", DisposableScope::new());
        if acknowledge {
            fixture = fixture.acknowledge_disposable_database();
        }
        let (owner, setup) = fixture.resources("owner", "ready");
        graph.add(owner);
        graph.add(setup);
        assert!(graph.start().await.is_err());
        assert!(pool.is_closed());
    }
}

fn service_graph() -> ResourceGraph {
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "db",
        Postgres::from_env("APIKIT_TEST_POSTGRES_URL", PoolBudget::default())
            .allow_unencrypted_test_connection(),
    ));
    graph
}

async fn observer() -> sqlx::PgPool {
    sqlx::PgPool::connect(&std::env::var("APIKIT_TEST_POSTGRES_URL").expect("owned test DSN"))
        .await
        .expect("owned PostgreSQL must be available")
}

async fn schema_exists(pool: &sqlx::PgPool, scope: &DisposableScope) -> bool {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_namespace WHERE nspname = $1)")
        .bind(scope.name())
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_fixture_isolates_identical_data_and_cleans_after_dependents() {
    let observer = observer().await;
    let first = DisposableScope::new();
    let second = DisposableScope::new();
    let mut graph = service_graph();
    for (scope, owner_name, setup_name) in [
        (&first, "first-owner", "first-ready"),
        (&second, "second-owner", "second-ready"),
    ] {
        let (owner, setup) = PostgresFixture::new("db", scope.clone())
            .acknowledge_disposable_database()
            .setup_sql("CREATE TABLE fixture_rows (id INTEGER PRIMARY KEY)")
            .setup_sql("INSERT INTO fixture_rows VALUES (7)")
            .resources(owner_name, setup_name);
        graph.add(owner);
        graph.add(setup);
    }
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::PgPool>("db").unwrap();
    for name in ["first-ready", "second-ready"] {
        let handle = running
            .registry()
            .get::<PostgresFixtureHandle>(name)
            .unwrap();
        let mut transaction = pool.begin().await.unwrap();
        handle.select(&mut transaction).await.unwrap();
        let id: i32 = sqlx::query_scalar("SELECT id FROM fixture_rows")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(id, 7);
        transaction.commit().await.unwrap();
    }
    // A scope clone cannot start another independent owner while the first lives.
    let mut duplicate = service_graph();
    let (owner, setup) = PostgresFixture::new("db", first.clone())
        .acknowledge_disposable_database()
        .resources("duplicate-owner", "duplicate-ready");
    duplicate.add(owner);
    duplicate.add(setup);
    assert!(duplicate.start().await.is_err());
    assert!(schema_exists(&observer, &first).await);
    assert!(schema_exists(&observer, &second).await);
    assert!(running.shutdown().await.is_empty());
    assert!(pool.is_closed());
    assert!(!schema_exists(&observer, &first).await);
    assert!(!schema_exists(&observer, &second).await);
    observer.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_fixture_failed_or_cancelled_setup_keeps_cleanup_owned() {
    let observer = observer().await;
    for (sql, timeout) in [
        (
            "INSERT INTO no_such_fixture_table VALUES (1)",
            Duration::from_secs(2),
        ),
        ("SELECT pg_sleep(2)", Duration::from_millis(60)),
    ] {
        let scope = DisposableScope::new();
        let mut graph = service_graph();
        let (owner, setup) = PostgresFixture::new("db", scope.clone())
            .acknowledge_disposable_database()
            .setup_sql("CREATE TABLE partial_fixture (id INTEGER)")
            .setup_sql(sql)
            .resources("owner", "ready");
        graph.add(owner);
        graph.add(setup.timeouts(timeout, Duration::from_secs(3)));
        let error = match graph.start().await {
            Ok(_) => panic!("invalid or cancelled setup must fail"),
            Err(error) => error,
        };
        // Cleanup failure is not silently accepted as successful rollback.
        match error {
            apikit_rs::core::LifecycleError::Startup { rollback, .. } => {
                assert!(rollback.is_empty())
            }
            other => panic!("unexpected lifecycle outcome: {other}"),
        }
        assert!(!schema_exists(&observer, &scope).await);
    }
    observer.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_fixture_never_adopts_or_drops_existing_schema() {
    let observer = observer().await;
    let scope = DisposableScope::new();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA \"{}\"",
        scope.name()
    )))
    .execute(&observer)
    .await
    .unwrap();
    let mut graph = service_graph();
    let (owner, setup) = PostgresFixture::new("db", scope.clone())
        .acknowledge_disposable_database()
        .resources("owner", "ready");
    graph.add(owner);
    graph.add(setup);
    assert!(graph.start().await.is_err());
    assert!(schema_exists(&observer, &scope).await);
    // The test created this sentinel explicitly; only that owner may remove it.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA \"{}\"",
        scope.name()
    )))
    .execute(&observer)
    .await
    .unwrap();
    observer.close().await;
}

struct WaitAfterFixture(Arc<tokio::sync::Notify>);

#[async_trait]
impl Resource for WaitAfterFixture {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.notify_one();
        std::future::pending().await
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_fixture_dropped_start_waiter_cleans_committed_setup() {
    let observer = observer().await;
    let scope = DisposableScope::new();
    let entered = Arc::new(tokio::sync::Notify::new());
    let mut graph = service_graph();
    let (owner, setup) = PostgresFixture::new("db", scope.clone())
        .acknowledge_disposable_database()
        .setup_sql("CREATE TABLE committed_fixture (id INTEGER)")
        .resources("owner", "ready");
    graph.add(owner);
    graph.add(setup);
    graph.add(
        ResourceSpec::new("waiting-application", WaitAfterFixture(entered.clone()))
            .depends_on("ready"),
    );
    let startup = tokio::spawn(graph.start());
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    assert!(schema_exists(&observer, &scope).await);
    startup.abort();
    assert!(startup.await.is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        while schema_exists(&observer, &scope).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the existing resource coordinator must retain cleanup ownership");
    observer.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_fixture_cleanup_waits_for_commit_fence_and_preserves_foreign_marker() {
    let observer = observer().await;
    let scope = DisposableScope::new();
    let mut graph = service_graph();
    let (owner, setup) = PostgresFixture::new("db", scope.clone())
        .acknowledge_disposable_database()
        .resources("owner", "ready");
    graph.add(owner);
    graph.add(setup);
    let running = graph.start().await.unwrap();
    let mut transaction = observer.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(scope.name())
        .execute(&mut *transaction)
        .await
        .unwrap();
    // Replacing the ownership marker models an independently replaced schema.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "COMMENT ON SCHEMA \"{}\" IS 'another-owner'",
        scope.name()
    )))
    .execute(&mut *transaction)
    .await
    .unwrap();
    let shutdown = running.shutdown();
    tokio::pin!(shutdown);
    assert!(
        tokio::time::timeout(Duration::from_millis(75), &mut shutdown)
            .await
            .is_err()
    );
    transaction.commit().await.unwrap();
    let failures = shutdown.await;
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].name, "owner");
    assert!(schema_exists(&observer, &scope).await);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA \"{}\"",
        scope.name()
    )))
    .execute(&observer)
    .await
    .unwrap();
    observer.close().await;
}
